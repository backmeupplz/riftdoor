# For test.sh: runs the network that the app's tests need, until they end, and sets $url to its server and $log to a file
# that gets the codes it mails.
log=$(mktemp)
cargo test --locked --test network --no-run
cargo test --locked --test network -- --ignored --nocapture --exact a_network_for_apps >"$log" 2>&1 &
trap 'pkill -P $!; rm -f "$log"' EXIT # the test that cargo runs
until url=$(sed -n 's/^ready: //p' "$log") && [ -n "$url" ]; do
  kill -0 $! || { cat "$log"; exit 1; }
  sleep 1
done
