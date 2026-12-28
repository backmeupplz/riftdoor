#!/bin/sh
# After the .deb or .rpm is installed or updated. `riftdoor install` is what starts the service, once there's an account.
if [ -d /run/systemd/system ]; then
  systemctl daemon-reload
  systemctl try-restart riftdoor.service # an update, while it runs
fi || true
