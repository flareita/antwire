#!/bin/sh
# Installs or updates antwire as a systemd service on a Linux server.
#
# Run it as root on the server:
#
#   sh vps-install.sh 2.0.4-beta                 download that version
#   sh vps-install.sh antwire-2.0.4-beta-linux-x86_64.tar.gz
#
# The first time it creates the antwire user, the folder /var/lib/antwire
# with antwire.ini and the service antwire.service. Later runs replace only
# the program (and the room, when ROOM is given) and keep the identity, the
# configuration and the data of the room.
#
# Settings for the first install, as variables:
#
#   NAME=ada            name of the node (default: the name in IMPORT or ant)
#   COUNTRY=DE          ISO country code shown to others
#   PORT=11011          TCP port, open it in the firewall of the server
#   SEED=host:port      seed for the first contact (default www.flare.it:11011)
#   IMPORT=/root/.config/antwire
#                       folder of a node already running by hand: its identity,
#                       contacts and caches are copied and the node keeps its
#                       fingerprint and its name
#   ROOM=./room         folder of a BBS room to host (copied to /srv/antwire/room),
#                       or the name of an example in the archive: winter,
#                       guess or videotel
#   MODE=auto           auto tests whether others reach the port, direct
#                       is for a public address on the server itself
#   KIND=bbs            bbs or room
#   TITLE="..."         title of the room, at most 32 characters
#
# Example: NAME=ada COUNTRY=DE ROOM=winter sh vps-install.sh 2.0.4-beta
set -eu

BASE_URL=https://flare.it/download
BIN=/usr/local/bin/antwire
STATE=/var/lib/antwire
SRV=/srv/antwire
UNIT=/etc/systemd/system/antwire.service
USER_NAME=antwire

die() {
    echo "vps-install.sh: $*" >&2
    exit 1
}

[ "$(id -u)" = 0 ] || die "run it as root"
[ $# = 1 ] || die "give a version, such as 2.0.4-beta, or a .tar.gz archive"
command -v systemctl >/dev/null || die "systemd is needed"
[ "$(uname -s)" = Linux ] || die "this script is for Linux servers"

case "$(uname -m)" in
x86_64 | amd64) arch=linux-x86_64 ;;
aarch64 | arm64) arch=linux-arm64 ;;
*) die "no antwire build for $(uname -m)" ;;
esac

PORT=${PORT:-11011}
SEED=${SEED-www.flare.it:11011}
MODE=${MODE:-auto}
KIND=${KIND:-bbs}
TITLE=${TITLE:-}
COUNTRY=${COUNTRY:-}
ROOM=${ROOM:-}
IMPORT=${IMPORT:-}
NAME=${NAME:-}

# Values that go in antwire.ini must stay on one line.
for v in "$NAME" "$COUNTRY" "$PORT" "$SEED" "$KIND" "$TITLE"; do
    [ "$(printf '%s' "$v" | tr -d '\r\n')" = "$v" ] || die "settings must not contain line breaks"
done
case "$PORT" in '' | *[!0-9]*) die "PORT must be a number" ;; esac
[ "$PORT" -ge 1024 ] && [ "$PORT" -le 65535 ] || die "PORT must be between 1024 and 65535"
case "$KIND" in bbs | room) ;; *) die "KIND must be bbs or room" ;; esac
case "$MODE" in auto | direct | nat) ;; *) die "MODE must be auto, direct or nat" ;; esac
case "$COUNTRY" in '' | [A-Za-z][A-Za-z]) ;; *) die "COUNTRY must be two letters" ;; esac
[ "${#TITLE}" -le 32 ] || die "TITLE has more than 32 characters"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# --- The program -----------------------------------------------------------

case "$1" in
*.tar.gz)
    [ -f "$1" ] || die "no archive $1"
    archive=$1
    ;;
*)
    v=$1
    case "$v" in *[!0-9a-z.-]* | [!0-9]* | '') die "bad version $v" ;; esac
    name="antwire-$v-$arch.tar.gz"
    echo "· downloading $name"
    curl -fsSL --proto '=https' --tlsv1.2 -o "$work/$name" "$BASE_URL/antwire-$v/$name"
    curl -fsSL --proto '=https' --tlsv1.2 -o "$work/SHA256SUMS" "$BASE_URL/antwire-$v/SHA256SUMS"
    (cd "$work" && grep " $name\$" SHA256SUMS | sha256sum -c -) >/dev/null ||
        die "the checksum of $name does not match"
    echo "· checksum ok"
    archive="$work/$name"
    ;;
esac

mkdir "$work/x"
tar -xzf "$archive" -C "$work/x" --no-same-owner --no-same-permissions
new=$(find "$work/x" -maxdepth 2 -type f -name antwire | head -n 1)
[ -n "$new" ] || die "no antwire program in $archive"
"$new" --version >/dev/null 2>&1 || die "the program in $archive does not run on this machine"

# --- User and folders ------------------------------------------------------

if ! id "$USER_NAME" >/dev/null 2>&1; then
    echo "· creating the user $USER_NAME"
    useradd --system --home-dir "$STATE" --no-create-home \
        --shell /usr/sbin/nologin --user-group "$USER_NAME"
fi

# The folder belongs to root and the group antwire may write in it. The
# sticky bit lets the service make its own files (identity, caches) but
# not delete or replace antwire.ini, which stays root's.
mkdir -p "$STATE"
chown root:"$USER_NAME" "$STATE"
chmod 1770 "$STATE"

if [ -n "$IMPORT" ]; then
    [ -f "$IMPORT/identity.key" ] || die "no identity.key in $IMPORT"
    if [ -f "$STATE/identity.key" ] && ! cmp -s "$IMPORT/identity.key" "$STATE/identity.key"; then
        die "$STATE already has another identity.key, remove it first to import"
    fi
    echo "· importing the identity from $IMPORT"
    for f in identity.key known_nodes ants.cache hosts.cache titles; do
        [ -f "$IMPORT/$f" ] || continue
        [ -L "$IMPORT/$f" ] && die "$IMPORT/$f is a link"
        install -m 600 -o "$USER_NAME" -g "$USER_NAME" "$IMPORT/$f" "$STATE/$f"
    done
    if [ -z "$NAME" ] && [ -f "$IMPORT/antwire.ini" ]; then
        NAME=$(sed -n 's/^[[:space:]]*name[[:space:]]*=[[:space:]]*\([A-Za-z0-9-]*\).*/\1/p' "$IMPORT/antwire.ini" | head -n 1 | tr 'A-Z' 'a-z')
    fi
fi

# A bare name that is not a folder here is an example of the archive.
case "$ROOM" in
*/* | '') ;;
*)
    if [ ! -d "$ROOM" ]; then
        example="$(dirname "$new")/examples/$ROOM"
        [ -d "$example" ] || die "no room folder $ROOM, and no such example in the archive"
        ROOM=$example
    fi
    ;;
esac

if [ -n "$ROOM" ]; then
    [ -d "$ROOM" ] || die "no room folder $ROOM"
    [ -f "$ROOM/main.rhai" ] || die "a room needs $ROOM/main.rhai"
    # Copied as root: a link could bring any file of the server into the
    # room, where visitors may read it.
    [ -z "$(find "$ROOM" -type l | head -n 1)" ] || die "the room folder contains links, remove them"
    "$new" check "$ROOM" || die "the room has errors, see above"
    echo "· copying the room to $SRV/room"
    mkdir -p "$SRV"
    chmod 755 "$SRV"
    rm -rf "$SRV/room.new"
    mkdir "$SRV/room.new"
    (cd "$ROOM" && tar -cf - --exclude=./data .) | tar -xf - -C "$SRV/room.new" --no-same-owner
    chown -R root:root "$SRV/room.new"
    chmod -R u=rwX,go=rX "$SRV/room.new"
    # The data of the visitors stays across updates.
    if [ -d "$SRV/room/data" ]; then
        mv "$SRV/room/data" "$SRV/room.new/data"
    elif [ -d "$ROOM/data" ]; then
        cp -R "$ROOM/data" "$SRV/room.new/data"
    else
        mkdir "$SRV/room.new/data"
    fi
    chown -R "$USER_NAME:$USER_NAME" "$SRV/room.new/data"
    chmod -R u=rwX,go= "$SRV/room.new/data"
    rm -rf "$SRV/room"
    mv "$SRV/room.new" "$SRV/room"
fi

# --- Configuration ---------------------------------------------------------

ini="$STATE/antwire.ini"
if [ -f "$ini" ]; then
    echo "· keeping $ini"
else
    echo "· writing $ini"
    # Others see it as name@digits, the digits from the fingerprint.
    [ -n "$NAME" ] || NAME=ant
    bbs=no
    [ -d "$SRV/room" ] && bbs=yes
    {
        echo "[node]"
        echo "; one word: a-z, 0-9 and -, 3 to 16 characters"
        echo "name = $NAME"
        echo "port = $PORT"
        echo "country = $COUNTRY"
        echo "; a server knows its country, it does not ask ifconfig.co"
        echo "geolocate = no"
        echo "listed = yes"
        echo "; auto tests the port, direct trusts a public address at once"
        echo "mode = $MODE"
        echo "; a server has no home router to ask for a port"
        echo "upnp = no"
        echo "lan = no"
        echo "downloads = $STATE/downloads"
        echo
        echo "[crypto]"
        echo "ciphers = aes256-gcm, twofish-gcm, serpent-gcm"
        echo
        echo "[seeds]"
        [ -n "$SEED" ] && echo "1 = $SEED"
        echo
        echo "[bbs]"
        echo "enabled = $bbs"
        echo "path = $SRV/room"
        echo "kind = $KIND"
        echo "title = $TITLE"
    } >"$ini"
fi
chown root:"$USER_NAME" "$ini"
chmod 640 "$ini"

# --- Service ---------------------------------------------------------------

cat >"$UNIT" <<EOF
[Unit]
Description=antwire node
Documentation=https://antwire.flare.it
Wants=network-online.target
After=network-online.target

[Service]
Type=simple
User=$USER_NAME
Group=$USER_NAME
ExecStart=$BIN -c $ini serve
Restart=on-failure
RestartSec=5
# antwire says goodbye to the colony on SIGTERM.
TimeoutStopSec=15
UMask=0077

# Nothing to gain: no capabilities, no new privileges.
NoNewPrivileges=yes
CapabilityBoundingSet=
AmbientCapabilities=
RestrictSUIDSGID=yes

# A read-only system. The service writes only its folder and the data of
# the room.
ProtectSystem=strict
ReadWritePaths=$STATE
ReadWritePaths=-$SRV/room/data
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectKernelLogs=yes
ProtectControlGroups=yes
ProtectClock=yes
ProtectHostname=yes
ProtectProc=invisible
ProcSubset=pid
RemoveIPC=yes
KeyringMode=private

# Only TCP and UDP over IPv4 and IPv6.
RestrictAddressFamilies=AF_INET AF_INET6
RestrictNamespaces=yes
LockPersonality=yes
MemoryDenyWriteExecute=yes
RestrictRealtime=yes
SystemCallArchitectures=native
SystemCallFilter=@system-service
SystemCallFilter=~@privileged
SystemCallErrorNumber=EPERM

# A ceiling if something goes wrong.
MemoryMax=512M
TasksMax=2048
LimitNOFILE=4096

[Install]
WantedBy=multi-user.target
EOF

# --- Start -----------------------------------------------------------------

running=no
systemctl is-active --quiet antwire && running=yes
if [ "$running" = no ] && command -v ss >/dev/null && ss -ltnH "sport = :$PORT" | grep -q .; then
    die "port $PORT is busy: stop the antwire started by hand first, then run this again"
fi

[ "$running" = yes ] && systemctl stop antwire
install -m 755 -o root -g root "$new" "$BIN.new"
mv -f "$BIN.new" "$BIN"
systemctl daemon-reload
systemctl enable --quiet antwire
systemctl restart antwire
sleep 3
systemctl is-active --quiet antwire || {
    journalctl -u antwire -n 20 --no-pager
    die "the service did not start, see above"
}

echo "· $("$BIN" --version | head -n 1) runs as the service antwire"
echo
echo "  journalctl -u antwire -f      the log"
echo "  systemctl restart antwire     after editing $ini"
echo "  sudo -u $USER_NAME $BIN -c $ini ants    the known nodes"
echo "  sudo -u $USER_NAME $BIN -c $ini visitors             who entered the room"
echo "  sudo -u $USER_NAME $BIN -c $ini block <name@digits>  keep somebody out"
echo
echo "Open TCP port $PORT in the firewall of the server and of the provider."
