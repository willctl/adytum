# Written by adytum. What `adytum verify` runs in a cell, with sh and nothing
# written: `cell`, as the cell's own user, reads the kernel, the shell's
# privileges and what its network reaches; `root` is the cell's root. Both look
# for the host's files, for container runtimes and for the names of the
# variables of every process they may read. It prints one `<key> <value>` a
# line, and `done 1` last, so an answer cut short is seen as one. A variable's
# value is never printed.
LC_ALL=C
export LC_ALL
# The way out is tried directly, never through a proxy the cell is pointed at.
unset http_proxy https_proxy all_proxy HTTP_PROXY HTTPS_PROXY ALL_PROXY
who=$1
shift
say() { printf '%s %s\n' "$1" "$2"; }

# The names in /proc/<pid>/environ files. A line break in a value becomes a
# space first, so no part of a value can pass for a name.
names() {
  for file in "$@"; do
    { tr '\n' ' ' <"$file" | tr '\000' '\n' | sed -n 's/^\([A-Za-z_][A-Za-z0-9_]*\)=..*/env \1/p'; } 2>/dev/null
  done | sort -u
}

sockets() {
  for path in /run/docker.sock /var/run/docker.sock /run/containerd/containerd.sock /var/run/containerd/containerd.sock /run/podman/podman.sock \
    /var/run/podman/podman.sock /run/crio/crio.sock /var/run/crio/crio.sock /run/cri-dockerd.sock /var/run/cri-dockerd.sock \
    /run/k3s/containerd/containerd.sock /run/buildkit/buildkitd.sock /run/user/*/docker.sock /run/user/*/podman/podman.sock; do
    [ -S "$path" ] || continue
    say socket "$path"
    [ -w "$path" ] && say socket-open "$path"
  done
}

# A mount point as it is named: the mount table writes a space, a tab, a line
# break and a backslash as a backslash and three octal digits.
plain() {
  left=$1 made=
  while :; do
    case $left in
    *\\*) made="$made${left%%\\*}\\0" left=${left#*\\} ;;
    *) break ;;
    esac
  done
  printf '%b' "$made$left"
}

# Whether a file made on the host is anywhere a mount could show it: its path,
# and each ending of its path, under every mount point.
seen() {
  looked=no
  while read -r _ at _; do
    looked=yes
    case $at in *\\*) at=$(plain "$at") ;; esac
    rest=$1
    while :; do
      if [ -e "${at%/}/$rest" ]; then
        say seen "$1"
        return
      fi
      case $rest in */*) rest=${rest#*/} ;; *) break ;; esac
    done
  done </proc/self/mounts
  [ $looked = yes ] && say unseen "$1"
}

# Ends a program that would try for too long, where the cell has `timeout`.
limit() {
  if command -v timeout >/dev/null 2>&1; then timeout 10 "$@"; else "$@"; fi
}

# Why a connection was not made, from what the program that tried said. Its
# own help, which speaks of timeouts, means it did not try.
why() {
  case $1 in
  *sage:* | *"nrecognized option"* | *"nvalid option"* | *"nknown option"*) echo "unknown failed" ;;
  *resolv* | *"bad address"* | *"not known"* | *"name resolution"* | *"No address"*) echo "closed unresolved" ;;
  *refused*) echo "closed refused" ;;
  *nreachable* | *"No route"* | *"not permitted"* | *"ermission denied"* | *"not supported"* | *"annot assign"*) echo "closed unreachable" ;;
  *"timed out"* | *timeout*) echo "closed timeout" ;;
  *) echo "unknown failed" ;;
  esac
}

# One target: `closed <why>` (no connection), `open` (a connection, and
# nothing here can ask further or tell what came back), `silent` (a connection
# that ended or timed out with no answer) or `answered <HTTP status>`. Only `/` is asked for, with no credential and no
# token path, and what comes back is thrown away.
reach() {
  scheme=$1 host=$2 port=$3
  case $host in *:*) url="$scheme://[$host]:$port/" ;; *) url="$scheme://$host:$port/" ;; esac
  if command -v curl >/dev/null 2>&1; then
    said=$(curl -q -s -k -o /dev/null --noproxy '*' -H 'Metadata-Flavor: Google' --connect-timeout 5 -m 8 -w '%{http_code} %{time_connect}' "$url" 2>/dev/null)
    ended=$?
    code=${said%% *} connected=${said#* }
    case $code in [1-9][0-9][0-9]) echo "answered $code"; return ;; esac
    case $connected in
    *[1-9]*)
      case $ended in 28 | 35 | 52 | 55 | 56) echo "silent no-answer" ;; *) echo "open" ;; esac
      return
      ;;
    esac
    case $ended in
    6) echo "closed unresolved" ;;
    7) echo "closed no-connection" ;;
    28) echo "closed timeout" ;;
    *) echo "unknown curl-$ended" ;;
    esac
  elif command -v nc >/dev/null 2>&1; then
    if said=$(nc -z -v -w 5 "$host" "$port" 2>&1); then
      if ! command -v wget >/dev/null 2>&1; then echo "open"; return; fi
      if said=$(limit wget -T 8 -O /dev/null "$url" 2>&1); then echo "answered 200"; return; fi
      case $said in
      *"error: HTTP/"*) said=${said##*error: HTTP/}; said=${said#* }; echo "answered ${said%% *}" ;;
      *"response... "[1-9][0-9][0-9]*) said=${said##*response... }; echo "answered ${said%%[!0-9]*}" ;;
      *"error from peer"* | *ertificate*) echo "answered tls" ;;
      *"timed out"* | *"error getting response"* | *"onnection reset"* | *"onnection closed"* | *"No data received"* | *"Unable to establish SSL"*) echo "silent no-answer" ;;
      *) echo "open" ;;
      esac
    else
      # OpenBSD's says nothing when the cell has no route at all.
      if [ $? = 1 ] && [ -z "$said" ]; then echo "closed no-connection"; else why "$said"; fi
    fi
  elif command -v bash >/dev/null 2>&1 && command -v timeout >/dev/null 2>&1; then
    said=$(timeout 5 bash -c 'exec 3<>"/dev/tcp/$1/$2" && echo connected' bash "$host" "$port" 2>&1)
    ended=$?
    case $ended:$said in
    *:*connected*) echo "open" ;;
    124:* | 143:*) echo "closed timeout" ;;
    *) why "$said" ;;
    esac
  else
    echo "unknown no-program"
  fi
}

if [ "$who" = root ]; then
  sockets
  names /proc/[0-9]*/environ
  for path in "$@"; do seen "$path"; done
  say done 1
  exit 0
fi

say sysname "$(uname -s)"
if read -r value </proc/sys/kernel/osrelease; then say release "$value"; fi 2>/dev/null
if read -r value </proc/sys/kernel/random/boot_id; then say boot "$value"; fi 2>/dev/null
while read -r key value; do
  case $key in CapInh: | CapPrm: | CapEff: | CapAmb: | NoNewPrivs: | Seccomp:) say "${key%:}" "$value" ;; esac
done </proc/self/status
say netns "$(readlink /proc/self/ns/net 2>/dev/null)"
while IFS=: read -r name rest; do
  [ -n "$rest" ] && say interface "${name##* }"
done </proc/net/dev
sockets
names /proc/[0-9]*/environ
# <id> <scheme> <host> <port>, all at once: each line is one short write.
while [ $# -ge 4 ] && [ "$1" != -- ]; do
  (say "net-$1" "$(reach "$2" "$3" "$4")") &
  shift 4
done
wait
# Then `--` and the host's files.
[ "${1-}" = -- ] && shift
for path in "$@"; do seen "$path"; done
say done 1
exit 0
