//! What a viewer says to the screen share (RFB, RFC 6143), read as it
//! passes, so a view knows when its person has signed in, copies and
//! pastes. Bytes go on as they came, but for the Mac's Command and Option
//! keys, which go on as Control when `mac` is set. A message this does not
//! know turns the reading off for that connection and passes everything on.

use std::collections::BTreeSet;

/// One thing to do for what a viewer sent, in order.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Step {
    Send(Vec<u8>),
    /// The viewer gave the password and is in.
    Entered,
    /// The keys for a copy or a cut are about to go on.
    Copy,
    /// The keys for a paste, or the click that opens a menu with one, are
    /// about to go on.
    Paste,
}

enum State {
    Version,
    Choice,
    Answer,
    Init,
    Messages,
    /// Text of a clipboard message, passed on as it comes.
    Text(usize),
    /// Everything is passed on unread.
    Unread,
}

pub(super) struct Reader {
    mac: bool,
    state: State,
    held: Vec<u8>,
    control: BTreeSet<u32>,
    shift: BTreeSet<u32>,
    buttons: u8,
}

const CONTROL_L: u32 = 0xffe3;
const CONTROL_R: u32 = 0xffe4;
const SHIFT: [u32; 2] = [0xffe1, 0xffe2];
const INSERT: u32 = 0xff63;
const RIGHT_BUTTON: u8 = 0b100;
const VNC_PASSWORD: u8 = 2;
const NO_PASSWORD: u8 = 1;

/// Command and Option as Control: a viewer on a Mac sends them as Super,
/// Meta or Alt, whichever it chose. The right Option stays, as `AltGr`.
fn as_control(key: u32) -> u32 {
    match key {
        0xffeb | 0xffe7 | 0xffe9 => CONTROL_L,
        0xffec | 0xffe8 => CONTROL_R,
        other => other,
    }
}

fn number(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0, |n, b| n << 8 | u32::from(*b))
}

impl Reader {
    pub(super) fn new(mac: bool) -> Reader {
        Reader { mac, state: State::Version, held: Vec::new(), control: BTreeSet::new(), shift: BTreeSet::new(), buttons: 0 }
    }

    /// Takes the next bytes from the viewer. A message cut in two is held
    /// until its end comes.
    pub(super) fn push(&mut self, bytes: &[u8]) -> Vec<Step> {
        self.held.extend_from_slice(bytes);
        let mut steps = Vec::new();
        while let Some(len) = self.whole() {
            let message: Vec<u8> = self.held.drain(..len).collect();
            self.read(message, &mut steps);
        }
        steps
    }

    /// How long the message at the front is, once all of it is here.
    fn whole(&self) -> Option<usize> {
        let have = self.held.len();
        let need = match self.state {
            State::Version => 12,
            State::Choice | State::Init => 1,
            State::Answer => 16,
            State::Text(left) => left.min(have.max(1)),
            State::Unread => have.max(1),
            State::Messages => match self.held.first()? {
                0 => 20,
                2 if have < 4 => return None,
                2 => 4 + 4 * number(&self.held[2..4]) as usize,
                3 => 10,
                4 | 6 => 8,
                5 => 6,
                _ => have,
            },
        };
        (have >= need).then_some(need)
    }

    fn read(&mut self, message: Vec<u8>, steps: &mut Vec<Step>) {
        let mut message = message;
        match self.state {
            State::Version => {
                // Before 3.7 the server chooses, and this one always asks for the password.
                self.state = if message.starts_with(b"RFB 003.00") && message[10] < b'7' { State::Answer } else { State::Choice };
            }
            State::Choice => {
                self.state = match message[0] {
                    VNC_PASSWORD => State::Answer,
                    NO_PASSWORD => State::Init,
                    _ => State::Unread,
                };
            }
            State::Answer => self.state = State::Init,
            // A viewer sends this only once its password was right.
            State::Init => {
                self.state = State::Messages;
                steps.push(Step::Entered);
            }
            State::Text(left) => self.state = if left > message.len() { State::Text(left - message.len()) } else { State::Messages },
            State::Unread => {}
            State::Messages => match message[0] {
                4 => self.key(&mut message, steps),
                5 => {
                    if message[1] & !self.buttons & RIGHT_BUTTON != 0 {
                        steps.push(Step::Paste);
                    }
                    self.buttons = message[1];
                }
                // An extended clipboard message has a negative length.
                6 => {
                    let len = number(&message[4..8]).cast_signed().unsigned_abs() as usize;
                    if len > 0 {
                        self.state = State::Text(len);
                    }
                }
                0 | 2 | 3 => {}
                _ => self.state = State::Unread,
            },
        }
        match steps.last_mut() {
            Some(Step::Send(before)) => before.extend_from_slice(&message),
            _ => steps.push(Step::Send(message)),
        }
    }

    fn key(&mut self, message: &mut [u8], steps: &mut Vec<Step>) {
        let down = message[1] != 0;
        let sent = number(&message[4..8]);
        let key = if self.mac { as_control(sent) } else { sent };
        message[4..8].copy_from_slice(&key.to_be_bytes());
        for (held, is) in [(&mut self.control, key == CONTROL_L || key == CONTROL_R), (&mut self.shift, SHIFT.contains(&key))] {
            if is && down {
                held.insert(sent);
            } else if is {
                held.remove(&sent);
            }
        }
        if !down {
            return;
        }
        let letter = u8::try_from(key).map(|b| b.to_ascii_lowercase()).ok();
        if (!self.control.is_empty() && letter == Some(b'v')) || (!self.shift.is_empty() && key == INSERT) {
            steps.push(Step::Paste);
        } else if !self.control.is_empty() && matches!(letter, Some(b'c' | b'x')) {
            steps.push(Step::Copy);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMANDS: [u32; 5] = [0xffeb, 0xffec, 0xffe7, 0xffe8, 0xffe9];

    fn key(down: bool, key: u32) -> Vec<u8> {
        [&[4, u8::from(down), 0, 0][..], &key.to_be_bytes()].concat()
    }

    /// As the Mac's Screen Sharing starts: version 3.3, the password's answer, the init.
    fn hello() -> Vec<u8> {
        [&b"RFB 003.003\n"[..], &[7; 16], &[1]].concat()
    }

    fn entered(mac: bool) -> Reader {
        let mut reader = Reader::new(mac);
        assert!(reader.push(&hello()).contains(&Step::Entered));
        reader
    }

    fn sent(steps: &[Step]) -> Vec<u8> {
        steps.iter().filter_map(|s| if let Step::Send(b) = s { Some(b.clone()) } else { None }).flatten().collect()
    }

    #[test]
    fn a_viewer_is_in_only_after_its_password_in_the_old_and_the_new_protocol() {
        let mut old = Reader::new(true);
        assert!(!old.push(&hello()[..28]).contains(&Step::Entered));
        assert_eq!(old.push(&[1]), [Step::Entered, Step::Send(vec![1])]);
        let mut new = Reader::new(true);
        assert!(!new.push(&[&b"RFB 003.008\n"[..], &[2], &[7; 16]].concat()).contains(&Step::Entered));
        assert_eq!(new.push(&[1]), [Step::Entered, Step::Send(vec![1])]);
    }

    #[test]
    fn command_v_is_a_paste_before_the_key_goes_on_as_control_v() {
        for command in COMMANDS {
            let mut reader = entered(true);
            let steps = reader.push(&[key(true, command), key(true, 0x76), key(false, 0x76), key(false, command)].concat());
            let control = as_control(command);
            assert_eq!(steps, [Step::Send(key(true, control)), Step::Paste, Step::Send([key(true, 0x76), key(false, 0x76), key(false, control)].concat())]);
            assert!(!reader.push(&key(true, 0x76)).contains(&Step::Paste), "a plain v is not a paste");
        }
    }

    #[test]
    fn without_a_mac_the_keys_go_on_as_they_came() {
        let bytes = [key(true, 0xffe9), key(true, 0x76)].concat();
        assert_eq!(entered(false).push(&bytes), [Step::Send(bytes)]);
        assert!(entered(false).push(&[key(true, CONTROL_L), key(true, 0x76)].concat()).contains(&Step::Paste));
    }

    #[test]
    fn a_copy_a_cut_shift_insert_and_a_right_click_are_told_apart() {
        let mut reader = entered(true);
        reader.push(&key(true, 0xffeb));
        assert!(reader.push(&key(true, 0x63)).contains(&Step::Copy));
        assert!(reader.push(&key(true, 0x78)).contains(&Step::Copy));
        reader.push(&key(false, 0xffeb));
        reader.push(&key(true, SHIFT[0]));
        assert!(reader.push(&key(true, INSERT)).contains(&Step::Paste));
        let click = |mask| [5, mask, 0, 1, 0, 1];
        assert!(!reader.push(&click(1)).contains(&Step::Paste), "a left click");
        assert!(reader.push(&click(4)).contains(&Step::Paste));
        assert!(!reader.push(&click(4)).contains(&Step::Paste), "still held");
    }

    #[test]
    fn a_connection_cut_at_any_byte_reads_the_same() {
        let encodings = [&[2, 0, 0, 2][..], &[0; 8]].concat();
        let text = [&[6, 0, 0, 0, 0, 0, 0, 5][..], &[4, 1, 0, 0, 0]].concat();
        let all = [hello(), encodings, vec![0; 20], vec![3; 10], text, key(true, 0xffeb), key(true, 0x76)].concat();
        let whole = Reader::new(true).push(&all);
        assert_eq!(whole.iter().filter(|s| **s == Step::Paste).count(), 1, "clipboard text is not read as keys");
        for size in 1..20 {
            let mut reader = Reader::new(true);
            let steps: Vec<Step> = all.chunks(size).flat_map(|c| reader.push(c)).collect();
            assert_eq!(sent(&steps), sent(&whole), "in pieces of {size}");
            assert_eq!(steps.iter().filter(|s| **s == Step::Paste).count(), 1, "in pieces of {size}");
        }
    }

    #[test]
    fn an_unknown_message_passes_and_nothing_after_it_is_read() {
        let mut reader = entered(true);
        let bytes = [vec![99, 1, 2], key(true, 0xffeb), key(true, 0x76)].concat();
        assert_eq!(reader.push(&bytes), [Step::Send(bytes)]);
        assert_eq!(reader.push(&[4]), [Step::Send(vec![4])], "nothing is held back");
    }
}
