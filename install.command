#!/bin/sh
# Double-click this file in the Finder to install antwire on macOS. It runs
# install.sh in a Terminal window and keeps the window open, so what it
# says can be read.
cd "$(dirname "$0")" || exit 1
./install.sh
status=$?
echo
printf 'Press Enter to close this window. '
read -r _
exit $status
