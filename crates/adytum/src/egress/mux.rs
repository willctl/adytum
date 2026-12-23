//! The connections of a cell, carried in frames over one stream. The other
//! end is a program in the cell, so everything it sends is checked and
//! bounded: how many connections, how long a frame, how much is held.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::{mpsc, Notify, Semaphore};
use tokio::task::{AbortHandle, JoinSet};

use super::proxy::Rules;
use crate::exec::Duplex;
use crate::Error;

const READY: u8 = 0;
const OPEN: u8 = 1;
const DATA: u8 = 2;
const END: u8 = 3;
const CLOSE: u8 = 4;
const TAKEN: u8 = 5;

/// As in `carry.py`.
const WINDOW: usize = 256 * 1024;
const CHUNK: usize = 16 * 1024;
const MOST: usize = 128;

struct Frame {
    kind: u8,
    number: u32,
    payload: Vec<u8>,
}

async fn read_frame<R: AsyncRead + Unpin>(from: &mut R) -> io::Result<Frame> {
    let kind = from.read_u8().await?;
    let number = from.read_u32().await?;
    let length = from.read_u32().await? as usize;
    if length > CHUNK {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "a frame longer than any the cell's program sends"));
    }
    let mut payload = vec![0; length];
    from.read_exact(&mut payload).await?;
    Ok(Frame { kind, number, payload })
}

fn frame(kind: u8, number: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(9 + payload.len());
    out.push(kind);
    out.extend_from_slice(&number.to_be_bytes());
    out.extend_from_slice(&u32::try_from(payload.len()).unwrap_or(0).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// Whether the program in the cell said it listens.
pub(super) async fn ready(stream: &mut Duplex) -> bool {
    matches!(read_frame(stream).await, Ok(Frame { kind: READY, .. }))
}

/// What a connection's cell sent and nobody has taken yet: bytes, not
/// frames, so a flood of tiny frames takes no more room than a few big ones.
#[derive(Default)]
struct Inbox {
    held: Mutex<(VecDeque<u8>, bool)>,
    wake: Notify,
}

impl Inbox {
    /// False when the cell sent more than its window, or more after its end.
    fn put(&self, data: &[u8]) -> bool {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        if held.1 || held.0.len() + data.len() > WINDOW {
            return false;
        }
        held.0.extend(data);
        self.wake.notify_one();
        true
    }

    fn end(&self) {
        self.held.lock().unwrap_or_else(PoisonError::into_inner).1 = true;
        self.wake.notify_one();
    }

    /// The next bytes, empty while there are none, and whether the end came.
    fn next(&self) -> (Vec<u8>, bool) {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let count = held.0.len().min(CHUNK);
        (held.0.drain(..count).collect(), held.1)
    }

    /// The next bytes, or `None` at the end.
    async fn take(&self) -> Option<Vec<u8>> {
        loop {
            match self.next() {
                (data, _) if !data.is_empty() => return Some(data),
                (_, true) => return None,
                _ => self.wake.notified().await,
            }
        }
    }
}

struct Connection {
    /// Which connection this is. The number is the cell's to use again, and
    /// the end of an earlier one must not be taken for this one's.
    serial: u64,
    inbox: Arc<Inbox>,
    /// Bytes this side may still send.
    credit: Arc<Semaphore>,
    task: AbortHandle,
}

/// Carries connections until the stream ends or a refusal cannot be put on
/// record, and says which.
pub(super) async fn carry(stream: Duplex, rules: Arc<Rules>) -> Error {
    let (mut from, mut to) = tokio::io::split(stream);
    let (send, mut sent) = mpsc::channel::<Vec<u8>>(64);
    let (arrive, mut arrived) = mpsc::channel::<io::Result<Frame>>(16);
    // In sets, so both end with this future.
    let mut ends = JoinSet::new();
    ends.spawn(async move {
        while let Some(bytes) = sent.recv().await {
            if to.write_all(&bytes).await.is_err() || to.flush().await.is_err() {
                return;
            }
        }
    });
    ends.spawn(async move {
        loop {
            let read = read_frame(&mut from).await;
            let last = read.is_err();
            if arrive.send(read).await.is_err() || last {
                return;
            }
        }
    });
    let mut tasks: JoinSet<(u32, u64, Result<(), Error>)> = JoinSet::new();
    let mut connections: HashMap<u32, Connection> = HashMap::new();
    let mut serial = 0u64;
    let gone = |why: String| Error::Tool { what: "the cell's proxy port".to_owned(), status: None, stderr: why };
    loop {
        let Frame { kind, number, payload } = tokio::select! {
            Some(done) = tasks.join_next(), if !tasks.is_empty() => {
                match done {
                    Ok((number, ended, Ok(()))) => {
                        if connections.get(&number).is_some_and(|open| open.serial == ended) {
                            connections.remove(&number);
                        }
                    }
                    Ok((_, _, Err(e))) => return e,
                    // Stopped by a CLOSE, which removed it.
                    Err(_) => {}
                }
                continue;
            }
            read = arrived.recv() => match read {
                Some(Ok(frame)) => frame,
                Some(Err(e)) => return gone(format!("The cell's end of it is gone: {e}.")),
                None => return gone("The cell's end of it is gone.".to_owned()),
            },
        };
        if kind == OPEN {
            // The tasks are counted, since each is a connection until it is over.
            if tasks.len() >= MOST || connections.contains_key(&number) {
                let _ = send.send(frame(CLOSE, number, &[])).await;
                continue;
            }
            let (inbox, credit) = (Arc::new(Inbox::default()), Arc::new(Semaphore::new(WINDOW)));
            let work = connection(number, inbox.clone(), credit.clone(), send.clone(), rules.clone());
            serial += 1;
            let task = tasks.spawn(async move { (number, serial, work.await) });
            connections.insert(number, Connection { serial, inbox, credit, task });
            continue;
        }
        let Some(open) = connections.get(&number) else { continue };
        let keeps_to_it = match kind {
            DATA => open.inbox.put(&payload),
            END => {
                open.inbox.end();
                true
            }
            TAKEN => {
                let count = <[u8; 4]>::try_from(payload.as_slice()).map_or(usize::MAX, |b| u32::from_be_bytes(b) as usize);
                let within = count <= WINDOW && open.credit.available_permits() + count <= WINDOW;
                if within {
                    open.credit.add_permits(count);
                }
                within
            }
            _ => false,
        };
        if !keeps_to_it {
            if kind != CLOSE {
                let _ = send.send(frame(CLOSE, number, &[])).await;
            }
            if let Some(open) = connections.remove(&number) {
                open.task.abort();
            }
        }
    }
}

async fn connection(number: u32, inbox: Arc<Inbox>, credit: Arc<Semaphore>, send: mpsc::Sender<Vec<u8>>, rules: Arc<Rules>) -> Result<(), Error> {
    let (near, far) = tokio::io::duplex(CHUNK);
    let (mut near_read, mut near_write) = tokio::io::split(near);
    let from_cell = async {
        while let Some(data) = inbox.take().await {
            // Taken even when the proxy is done with it, so the cell's side
            // can finish.
            let _ = near_write.write_all(&data).await;
            let count = u32::try_from(data.len()).unwrap_or(0).to_be_bytes();
            let _ = send.send(frame(TAKEN, number, &count)).await;
        }
        let _ = near_write.shutdown().await;
        Ok(())
    };
    let to_cell = async {
        let mut buf = vec![0; CHUNK];
        loop {
            let n = near_read.read(&mut buf).await.unwrap_or(0);
            let count = u32::try_from(n).unwrap_or(0);
            let Ok(permit) = credit.acquire_many(count).await else { return Ok(()) };
            permit.forget();
            let bytes = if n == 0 { frame(END, number, &[]) } else { frame(DATA, number, buf.get(..n).unwrap_or_default()) };
            if send.send(bytes).await.is_err() || n == 0 {
                return Ok(());
            }
        }
    };
    // An error ends this at once, whatever the cell still holds open: the
    // route closes with it.
    tokio::try_join!(rules.serve(far), from_cell, to_cell).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_cell_that_ignores_its_window_or_its_own_end_is_cut_off() {
        let inbox = Inbox::default();
        assert!(inbox.put(&vec![1; WINDOW]));
        assert!(!inbox.put(&[1]), "past the window");
        assert_eq!(inbox.take().await.map(|d| d.len()), Some(CHUNK));
        assert!(inbox.put(&[1]));
        inbox.end();
        assert!(!inbox.put(&[1]), "past its end");
        let mut left = 0;
        while let Some(data) = inbox.take().await {
            left += data.len();
        }
        assert_eq!(left, WINDOW - CHUNK + 1);
    }

    #[tokio::test]
    async fn a_frame_longer_than_a_chunk_is_never_read() {
        let mut long = frame(DATA, 1, &[]);
        long[5..9].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(read_frame(&mut long.as_slice()).await.is_err());
        let Ok(read) = read_frame(&mut frame(DATA, 7, b"abc").as_slice()).await else { panic!("a whole frame") };
        assert_eq!((read.kind, read.number, read.payload.as_slice()), (DATA, 7, b"abc".as_slice()));
    }

    /// A cell may close a number and use it again while the first connection
    /// is just ending; that end is the first's, not the second's.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_number_used_again_as_its_connection_ends_is_still_held() {
        let home = std::env::temp_dir().join(format!("adytum-mux-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let rules = Rules {
            allow: super::super::Allowlist::default(),
            denials: super::super::Denials::open(&home, &"adytum-test-mux".parse().unwrap()).unwrap(),
            dial: Arc::new(super::super::SystemDial),
        };
        let (ours, theirs) = crate::testing::duplex();
        let route = tokio::spawn(carry(ours, Arc::new(rules)));
        let (mut from, mut to) = tokio::io::split(theirs);
        let ask = |host: &str| format!("CONNECT {host}.example.com:443 HTTP/1.1\r\n\r\n").into_bytes();
        for number in 0..2000u32 {
            to.write_all(&[frame(OPEN, number, &[]), frame(DATA, number, &ask("first")), frame(END, number, &[])].concat()).await.unwrap();
            let since = std::time::Instant::now();
            while since.elapsed() < std::time::Duration::from_micros(u64::from(number % 100) * 3) {
                std::hint::spin_loop();
            }
            to.write_all(&[frame(CLOSE, number, &[]), frame(OPEN, number, &[])].concat()).await.unwrap();
            // The first is over by the time its last frames were read.
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            to.write_all(&frame(DATA, number, &ask("second"))).await.unwrap();
            let answered = async {
                let mut said = Vec::new();
                while !String::from_utf8_lossy(&said).contains("second.example.com:443 is not on") {
                    let read = read_frame(&mut from).await.unwrap();
                    if (read.kind, read.number) == (DATA, number) {
                        said.extend(read.payload);
                    }
                }
            };
            assert!(tokio::time::timeout(std::time::Duration::from_secs(5), answered).await.is_ok(), "{number} was forgotten while open");
            to.write_all(&frame(CLOSE, number, &[])).await.unwrap();
        }
        route.abort();
        let _ = std::fs::remove_dir_all(&home);
    }
}
