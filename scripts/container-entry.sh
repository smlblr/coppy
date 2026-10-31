#!/usr/bin/env bash
# Entry of a test container (TASK-4.3.1): starts the private system bus the shell's accounts and
# end-session code connect to, then runs the command. The bus goes with the container.
set -euo pipefail
dbus-daemon --config-file="$(dirname "$(realpath "${BASH_SOURCE[0]}")")/container-system-bus.conf" --fork --print-pid >/dev/null
exec "$@"
