#!/bin/sh
# Installs antwire from this folder.
#
# Without root it goes to ~/.local/bin, as root to /usr/local/bin.
# PREFIX=/some/dir ./install.sh puts it in /some/dir/bin instead.
# On macOS it also clears the quarantine flag of the download and signs
# the program locally, so Gatekeeper lets it run.
#
# When that folder is not in the PATH it offers to add it to the startup
# file of the shell (~/.zshrc for zsh, the shell of macOS) and says how to
# start antwire either way.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
bin="$here/antwire"
if [ ! -f "$bin" ]; then
    echo "install.sh: no antwire program next to this script" >&2
    exit 1
fi

if [ -n "${PREFIX:-}" ]; then
    dest="$PREFIX/bin"
elif [ "$(id -u)" = 0 ]; then
    dest=/usr/local/bin
else
    dest="$HOME/.local/bin"
fi

mkdir -p "$dest"
# Copy then rename so a running antwire is never overwritten in place.
cp "$bin" "$dest/antwire.new"
chmod 755 "$dest/antwire.new"

if [ "$(uname -s)" = Darwin ]; then
    xattr -cr "$dest/antwire.new" 2>/dev/null || true
    codesign --force --sign - "$dest/antwire.new" >/dev/null 2>&1 || true
fi

mv -f "$dest/antwire.new" "$dest/antwire"
version=$("$dest/antwire" --version 2>/dev/null | head -n 1) || version=antwire
echo "$version is installed in $dest/antwire"
echo

case ":$PATH:" in
*":$dest:"*)
    echo "To start it, open a terminal and type:"
    echo
    echo "  antwire"
    exit 0
    ;;
esac

case "${SHELL:-}" in
*/zsh) rc="$HOME/.zshrc" ;;
*/bash) rc="$HOME/.bashrc" ;;
*) rc="$HOME/.profile" ;;
esac
line="export PATH=\"$dest:\$PATH\""

if [ -f "$rc" ] && grep -qF "$line" "$rc"; then
    added=yes
else
    echo "The terminal does not find antwire yet: $dest is not in your PATH."
    answer=n
    if [ -t 0 ]; then
        printf 'Add it to %s now? [Y/n] ' "$rc"
        read -r answer || answer=n
        [ -n "$answer" ] || answer=y
    fi
    case "$answer" in
    [Yy]*)
        printf '\n# antwire\n%s\n' "$line" >>"$rc"
        echo "Added to $rc."
        echo
        added=yes
        ;;
    *)
        added=no
        echo
        echo "To add it yourself, type this once in a terminal:"
        echo
        echo "  echo '$line' >> $rc"
        echo
        ;;
    esac
fi

if [ "$added" = yes ]; then
    echo "Open a new terminal window and type:"
    echo
    echo "  antwire"
    echo
    echo "In a terminal that was already open, type first:"
    echo
    echo "  source $rc"
else
    echo "Until then start it with its full path:"
    echo
    echo "  $dest/antwire"
fi
