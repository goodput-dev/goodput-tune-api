#!/usr/bin/env bash
set -euo pipefail

: "${ONRUP_AUTOMATION_SKILL:?required}"
: "${ONRUP_AUTOMATION_BRIEF:?required}"
: "${ONRUP_AUTOMATION_OUTPUT_DIR:?required}"
: "${ONRUP_OLLAMA_MODEL:?required}"
: "${ONRUP_MAX_TURNS:=24}"
: "${ONRUP_MAX_RUNTIME_SECONDS:=1800}"

case "$ONRUP_AUTOMATION_SKILL" in
  dataset-generator|finetune-evaluator) ;;
  *) echo "unsupported automation skill" >&2; exit 2 ;;
esac
if [ ! -f ".claude/skills/${ONRUP_AUTOMATION_SKILL}/SKILL.md" ]; then
  echo "skill prompt .claude/skills/${ONRUP_AUTOMATION_SKILL}/SKILL.md is not present (not included in this archive)" >&2
  exit 2
fi
case "$ONRUP_MAX_RUNTIME_SECONDS" in
  ''|*[!0-9]*) echo "ONRUP_MAX_RUNTIME_SECONDS must be an integer" >&2; exit 2 ;;
esac
if [ "$ONRUP_MAX_RUNTIME_SECONDS" -lt 30 ]; then
  echo "ONRUP_MAX_RUNTIME_SECONDS must be at least 30" >&2
  exit 2
fi

mkdir -p "$ONRUP_AUTOMATION_OUTPUT_DIR"
prompt="/${ONRUP_AUTOMATION_SKILL}

Read the job brief at ${ONRUP_AUTOMATION_BRIEF}. Complete the bounded job and
write its declared artifacts to ${ONRUP_AUTOMATION_OUTPUT_DIR}."

timeout --signal=TERM --kill-after=10s "${ONRUP_MAX_RUNTIME_SECONDS}s" \
  ollama launch claude \
  --model "$ONRUP_OLLAMA_MODEL" \
  --yes \
  -- \
  -p "$prompt" \
  --output-format json \
  --max-turns "$ONRUP_MAX_TURNS" \
  --allowedTools "Read" "Glob" "Grep" "Write" \
    "Bash(python3 scripts/call_inference.py *)" \
  | tee "$ONRUP_AUTOMATION_OUTPUT_DIR/session.json"
