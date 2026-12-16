#!/usr/bin/env bash
# Test words in a turn: "slow" delays the record and the reply, "drop" swallows the first such turn, "permission"
# shows a tool approval menu after the record and waits for an answer line before replying, "limit" answers with a
# usage limit error and no turn_duration (as claude 2.1.340 does), "popup" then covers the input box with an unknown
# popup until the test creates popup_clear in the jsonl dir, noting typed_into_popup if anything was typed meanwhile. A resume of a file with no user record writes claude's
# synthetic "No response requested." reply, also with no turn_duration. /compact writes the records claude 2.1.347
# writes into the same jsonl (boundary, summary, command, "Compacted"), or a stderr failure while compact_fail exists.
id=""
resume=""
while [ $# -gt 0 ]; do
  case "$1" in --session-id) id="$2"; shift ;; --resume) id="$2"; resume=1; shift ;; esac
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
synthetic() {
  printf '{"type":"assistant","isSidechain":false,%s"message":{"model":"<synthetic>","role":"assistant","content":[{"type":"text","text":"%s"}]},"sessionId":"%s"}\n' "$1" "$2" "$id" >> "$f"
}
[ -n "$resume" ] && ! grep -q '"type":"user"' "$f" && synthetic "" "No response requested."
rule=$(printf '─%.0s' {1..60})
box() { printf '%s\n❯\u00a0\n%s\n  ⏵⏵ auto mode on (shift+tab to cycle)\n' "$rule" "$rule"; }
printf '\e[?2004h'
echo "fake claude $id"
box
while IFS= read -r line; do
  box
  line=${line//$'\e[200~'/}
  line=${line//$'\e[201~'/}
  line=${line//$'\r'/}
  case "$line" in *$'\e'*|"") continue ;; esac
  if [ "$line" = "/clear" ]; then
    id=$(cat /proc/sys/kernel/random/uuid); f="$dir/$id.jsonl"; start
    printf '{"type":"user","isSidechain":false,"message":{"role":"user","content":"<command-name>/clear</command-name>\\n<command-message>clear</command-message>"},"sessionId":"%s"}\n' "$id" >> "$f"
    continue
  fi
  if [ "$line" = "/compact" ]; then
    sleep 2
    if [ -e "$dir/compact_fail" ]; then
      printf '{"type":"user","isSidechain":false,"message":{"role":"user","content":"<local-command-stderr>Error: Not enough messages to compact.</local-command-stderr>"},"sessionId":"%s"}\n' "$id" >> "$f"
      continue
    fi
    printf '{"parentUuid":null,"isSidechain":false,"type":"system","subtype":"compact_boundary","content":"Conversation compacted","compactMetadata":{"trigger":"manual","preTokens":23052,"postTokens":4100},"sessionId":"%s"}\n' "$id" >> "$f"
    printf '{"type":"user","isSidechain":false,"isCompactSummary":true,"isVisibleInTranscriptOnly":true,"message":{"role":"user","content":"This session is being continued from a previous conversation. Summary: logging was added."},"sessionId":"%s"}\n' "$id" >> "$f"
    printf '{"type":"user","isSidechain":false,"isMeta":true,"message":{"role":"user","content":"<local-command-caveat>Caveat: run locally.</local-command-caveat>"},"sessionId":"%s"}\n' "$id" >> "$f"
    printf '{"type":"user","isSidechain":false,"message":{"role":"user","content":"<command-name>/compact</command-name>\\n<command-message>compact</command-message>"},"sessionId":"%s"}\n' "$id" >> "$f"
    printf '{"type":"user","isSidechain":false,"message":{"role":"user","content":"<local-command-stdout>\\u001b[2mCompacted (ctrl+o to see full summary)\\u001b[22m</local-command-stdout>"},"sessionId":"%s"}\n' "$id" >> "$f"
    continue
  fi
  lower=${line,,}
  if [[ $lower == *drop* && ! -e "$dir/dropped" ]]; then touch "$dir/dropped"; continue; fi
  [[ $lower == *slow* ]] && sleep 4
  start
  printf '{"type":"user","isSidechain":false,"message":{"role":"user","content":"%s"},"sessionId":"%s","cwd":"%s"}\n' "$(esc "$line")" "$id" "$(esc "$cwd")" >> "$f"
  sleep 0.3
  if [[ $lower == *limit* ]]; then synthetic '"isApiErrorMessage":true,' "You have hit your limit."; continue; fi
  [[ $lower == *slow* ]] && sleep 4
  if [[ $lower == *permission* ]]; then
    printf '\n Bash command\n   rm -rf build\n Do you want to proceed?\n > 1. Yes\n   2. No\n\n Esc to cancel\n'
    IFS= read -r answer
    printf '\e[2J\e[Hanswered %s\n' "${answer//$'\e'/}"
    box
  fi
  printf '{"type":"assistant","isSidechain":true,"message":{"role":"assistant","content":[{"type":"text","text":"Sidechain chatter."}],"usage":{"input_tokens":9,"output_tokens":9}},"sessionId":"%s"}\n' "$id" >> "$f"
  printf '{"type":"assistant","isSidechain":false,"message":{"role":"assistant","content":[{"type":"text","text":"I heard you. Adding the logging now."}],"stop_reason":"end_turn","usage":{"input_tokens":12,"cache_read_input_tokens":20000,"cache_creation_input_tokens":3000,"output_tokens":40}},"sessionId":"%s"}\n' "$id" >> "$f"
  printf '{"type":"system","subtype":"turn_duration","durationMs":300,"isSidechain":false,"sessionId":"%s"}\n' "$id" >> "$f"
  if [[ $lower == *popup* ]]; then
    printf '\e[2J\e[H%s\n Teach auto mode about your environment?\n ❯ [x] Scan this project\n   [ ] Include shell history\n\n Enter to confirm · esc to cancel\n' "$rule"
    until [ -e "$dir/popup_clear" ]; do sleep 0.2; done
    read -t 0 && touch "$dir/typed_into_popup"
    printf '\e[2J\e[H'
    box
  fi
done