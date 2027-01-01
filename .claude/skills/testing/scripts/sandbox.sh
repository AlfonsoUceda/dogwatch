#!/bin/bash
# The real dogwatch and the real Claude Code in a home of their own, with a stand-in for the model.
# OpenCode and Codex are in it too, when you have `opencode` and `codex`.
#
# sandbox.sh setup [BINARY]     makes the sandbox and starts the model (default: target/release/dogwatch)
# sandbox.sh start [VAR=VALUE]  opens dogwatch in a terminal of WIDTH by HEIGHT (100 by 30)
# sandbox.sh keys KEY...        presses keys and prints the screen: n "type:PERM deploy" Enter wait:6
# sandbox.sh paste TEXT         pastes, as a terminal does
# sandbox.sh resize WIDTH HEIGHT
# sandbox.sh screen             prints the screen
# sandbox.sh run COMMAND...     runs a command in the sandbox: run claude agents --json --all
# sandbox.sh stop               ends everything in the sandbox and deletes it
#
# SANDBOX is its folder (~/.cache/dogwatch-sandbox) and PORT the port of the model (8899). Give both
# another value to have a second one. Codex refuses to run in /tmp. Linux only: `stop` finds the
# processes in /proc.
set -eu
sandbox=${SANDBOX:-$HOME/.cache/dogwatch-sandbox}
port=${PORT:-8899}
here=$(cd "$(dirname "$0")" && pwd)
terminal() { tmux -L "dogwatch-$port" -f /dev/null "$@"; }
screen() { terminal capture-pane -t app -p; }

inside() {
    env -i HOME="$sandbox/home" PATH="$sandbox/bin:/usr/local/bin:/usr/bin:/bin" \
        TERM=xterm-256color COLORTERM=truecolor LANG=C.UTF-8 IS_SANDBOX=1 \
        ANTHROPIC_BASE_URL="http://127.0.0.1:$port" ANTHROPIC_AUTH_TOKEN=made-up \
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 "$@"
}

command=${1:-help}
[ $# -eq 0 ] || shift
case $command in
setup)
    [ ! -e "$sandbox" ] || { echo "$sandbox is there already; run stop first" >&2; exit 1; }
    binary=$(realpath "${1:-target/release/dogwatch}")
    mkdir -p "$sandbox"/{bin,home/.claude,code/shop,code/blog}
    touch "$sandbox/.dogwatch-sandbox"
    ln -s "$binary" "$sandbox/bin/dogwatch"
    for program in claude opencode codex node; do
        path=$(command -v "$program") && ln -s "$path" "$sandbox/bin/$program" || true
    done
    for project in shop blog; do
        git -C "$sandbox/code/$project" init -q -b main
        git -C "$sandbox/code/$project" -c user.name=test -c user.email=test@example.com \
            -c commit.gpgsign=false commit -q --allow-empty -m Start
    done
    # Skips the first screens of Claude Code, and trusts both projects.
    cat > "$sandbox/home/.claude.json" <<EOF
{"hasCompletedOnboarding": true, "projects": {
  "$sandbox/code/shop": {"hasTrustDialogAccepted": true},
  "$sandbox/code/blog": {"hasTrustDialogAccepted": true}}}
EOF
    # Without the mode, auto mode can allow a command instead of asking about it. Claude Code does not
    # continue a stopped agent when only the shell has the address of the model.
    cat > "$sandbox/home/.claude/settings.json" <<EOF
{"permissions": {"defaultMode": "default"},
 "env": {"ANTHROPIC_BASE_URL": "http://127.0.0.1:$port", "ANTHROPIC_AUTH_TOKEN": "made-up"}}
EOF
    # OpenCode allows nearly everything by itself, so it is told to ask.
    mkdir -p "$sandbox/home/.config/opencode" "$sandbox/home/.codex"
    cat > "$sandbox/home/.config/opencode/opencode.json" <<EOF
{"model": "made-up/model",
 "permissions": [{"action": "shell", "resource": "*", "effect": "ask"}, {"action": "edit", "resource": "*", "effect": "ask"}],
 "provider": {"made-up": {"npm": "@ai-sdk/openai-compatible", "models": {"model": {"name": "model"}},
   "options": {"baseURL": "http://127.0.0.1:$port/v1", "apiKey": "made-up"}}}}
EOF
    cat > "$sandbox/home/.codex/config.toml" <<EOF
model = "made-up"
model_provider = "made-up"
approval_policy = "on-request"
[model_providers.made-up]
name = "made-up"
base_url = "http://127.0.0.1:$port/v1"
wire_api = "responses"
[projects."$sandbox/code/shop"]
trust_level = "trusted"
[projects."$sandbox/code/blog"]
trust_level = "trusted"
EOF
    HOME="$sandbox/home" setsid python3 "$here/model.py" "$port" "$sandbox" > "$sandbox/model.err" 2>&1 < /dev/null &
    sleep 1
    [ ! -s "$sandbox/model.err" ] || { cat "$sandbox/model.err" >&2; exit 1; }
    echo "ready: $sandbox, with $(inside claude --version)" ;;
start)
    # The spare window keeps tmux alive when dogwatch ends.
    terminal has-session -t spare 2>/dev/null || terminal new-session -d -s spare "sleep 86400"
    terminal kill-session -t app 2>/dev/null || true
    terminal new-session -d -s app -x "${WIDTH:-100}" -y "${HEIGHT:-30}" -c "$sandbox/code/shop" \
        "SANDBOX='$sandbox' PORT=$port '$here/sandbox.sh' run env ${*:-A=1} dogwatch; echo dogwatch ended with \$?; sleep 86400"
    sleep 3
    screen ;;
keys)
    for key in "$@"; do
        case $key in
        wait:*) sleep "${key#wait:}" ;;
        type:*) terminal send-keys -t app -l -- "${key#type:}" ;;
        *) terminal send-keys -t app "$key" ;;
        esac
        sleep 0.3
    done
    sleep 0.4
    screen ;;
paste)
    terminal set-buffer -- "$1"
    terminal paste-buffer -p -t app
    sleep 0.5
    screen ;;
resize)
    terminal resize-window -t app -x "$1" -y "$2"
    sleep 1
    screen ;;
screen) screen ;;
run) inside "$@" ;;
stop)
    [ -e "$sandbox/.dogwatch-sandbox" ] || { echo "$sandbox is not a sandbox" >&2; exit 1; }
    terminal kill-server 2>/dev/null || true
    # Only processes that live in this home, never by name: your own agents are called claude too.
    for signal in TERM KILL; do
        for process in /proc/[0-9]*; do
            if grep -qzxF "HOME=$sandbox/home" "$process/environ" 2>/dev/null; then
                kill -$signal "${process#/proc/}" 2>/dev/null || true
            fi
        done
        sleep 1
    done
    rm -rf "$sandbox" ;;
*) sed -n '2,17s/^# \{0,1\}//p' "$0" ;;
esac
