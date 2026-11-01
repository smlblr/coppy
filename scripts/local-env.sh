# Sourced by the check, measurement and package scripts: the machine's own settings, then defaults.
# `scripts/local.env` (ignored by git) may set any of these for one checkout; see `.env.example`.
COPPY_REPO_ROOT="${COPPY_REPO_ROOT:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
if [[ -f "$COPPY_REPO_ROOT/scripts/local.env" ]]; then
    # shellcheck source=/dev/null
    source "$COPPY_REPO_ROOT/scripts/local.env"
fi
export COPPY_EVIDENCE_ROOT="${COPPY_EVIDENCE_ROOT:-$COPPY_REPO_ROOT/target/evidence}"
