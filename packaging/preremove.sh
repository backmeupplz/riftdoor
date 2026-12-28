#!/bin/sh
# Before the .deb ("remove") or .rpm (0) goes away; other arguments mean an update. Stops the service, and lets traffic out
# again if an exit was chosen, which nothing could do later. Not if a unit in /etc runs another copy.
case ${1:-} in
  remove | 0)
    other=$(sed -n 's/^ExecStart="\{0,1\}\([^" ]*\).*/\1/p' /etc/systemd/system/riftdoor.service 2>/dev/null)
    if [ -d /run/systemd/system ] && { [ "$other" = /usr/bin/riftdoor ] || [ ! -x "$other" ]; }; then /usr/bin/riftdoor uninstall; fi || true
    ;;
esac
