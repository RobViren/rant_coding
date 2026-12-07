#!/usr/bin/env bash
# Test words in a turn: "slow" delays the record and the reply, "drop" swallows the first such turn, "permission"
# shows a tool approval menu after the record and waits for an answer line before replying.
id=""
while [ $# -gt 0 ]; do
  case "$1" in --session-id|--resume) id="$2"; shift ;; esac
  shift
done
cwd=$(pwd -P)
dir="$HOME/.claude/projects/$(printf '%s' "$cwd" | sed 's/[^A-Za-z0-9]/-/g')"
mkdir -p "$dir"
f="$dir/$id.jsonl"
bridge="cse_fake_$$"
esc() { local s=${1//\\/\\\\}; printf '%s' "${s//\"/\\\"}"; }
start() {
  [ -s "$f" ] || printf '{"type":"bridge-session","sessionId":"%s","bridgeSessionId":"%s"}\n' "$id" "$bridge" >> "$f"
}
printf '\e[?2004h'
echo "fake claude $id"
while IFS= read -r line; do
  line=${line//$'\e[200~'/}
  line=${line//$'\e[201~'/}
  line=${line//$'\r'/}
  case "$line" in *$'\e'*|"") continue ;; esac
  if [ "$line" = "/clear" ]; then
    id=$(cat /proc/sys/kernel/random/uuid); f="$dir/$id.jsonl"; start
    printf '{"type":"user","isSidechain":false,"message":{"role":"user","content":"<command-name>/clear</command-name>\\n<command-message>clear</command-message>"},"sessionId":"%s"}\n' "$id" >> "$f"
    continue
  fi
  lower=${line,,}
  if [[ $lower == *drop* && ! -e "$dir/dropped" ]]; then touch "$dir/dropped"; continue; fi
  [[ $lower == *slow* ]] && sleep 4
  start
  printf '{"type":"user","isSidechain":false,"message":{"role":"user","content":"%s"},"sessionId":"%s","cwd":"%s"}\n' "$(esc "$line")" "$id" "$(esc "$cwd")" >> "$f"
  sleep 0.3
  [[ $lower == *slow* ]] && sleep 4
  if [[ $lower == *permission* ]]; then
    printf '\n Bash command\n   rm -rf build\n Do you want to proceed?\n > 1. Yes\n   2. No\n\n Esc to cancel\n'
    IFS= read -r answer
    printf '\e[2J\e[Hanswered %s\n' "${answer//$'\e'/}"
  fi
  printf '{"type":"assistant","isSidechain":true,"message":{"role":"assistant","content":[{"type":"text","text":"Sidechain chatter."}],"usage":{"input_tokens":9,"output_tokens":9}},"sessionId":"%s"}\n' "$id" >> "$f"
  printf '{"type":"assistant","isSidechain":false,"message":{"role":"assistant","content":[{"type":"text","text":"I heard you. Adding the logging now."}],"stop_reason":"end_turn","usage":{"input_tokens":12,"cache_read_input_tokens":20000,"cache_creation_input_tokens":3000,"output_tokens":40}},"sessionId":"%s"}\n' "$id" >> "$f"
  printf '{"type":"system","subtype":"turn_duration","durationMs":300,"isSidechain":false,"sessionId":"%s"}\n' "$id" >> "$f"
done