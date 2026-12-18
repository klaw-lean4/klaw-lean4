#!/usr/bin/env bash
# 규범 충돌 정답셋 대조 (#952). 빌드 산출물의 conflicts.jsonl 을 판정한 쌍(조문 키만)과 맞춰
# 보고 건수, 정답셋의 오탐·진짜 일치 건수, 판정 없는 건수, 판정된 것 가운데 정밀도를 낸다.
# 쓰기: scripts/norm_gold.sh [--gold 파일] 빌드디렉터리...
#   빌드디렉터리는 conflicts.jsonl 이 있는 코퍼스 디렉터리(예: OUT/law)나 그 위 디렉터리.
# 정답셋 줄: {"law","a","a_mod","b_law","b","b_mod","label":"오탐"|"진짜","pattern",...}
# 원문은 정답셋에 넣지 않는다(AGENTS.md 6). 문법을 바꿀 때마다 같은 빌드 샤드로 전후를 잰다.
set -euo pipefail
gold="$(dirname "$0")/../tests/gold/norm_conflicts_2026-12-14.jsonl"
if [ "${1:-}" = "--gold" ]; then
  [ $# -ge 2 ] || { echo "쓰기: $0 [--gold 파일] 빌드디렉터리..." >&2; exit 2; }
  gold=$2; shift 2
fi
[ $# -ge 1 ] || { echo "쓰기: $0 [--gold 파일] 빌드디렉터리..." >&2; exit 2; }
command -v jq >/dev/null || { echo "jq 가 필요하다" >&2; exit 2; }
files=()
for d in "$@"; do
  while IFS= read -r f; do files+=("$f"); done < <(find "$d" -maxdepth 2 -name conflicts.jsonl | sort)
done
[ ${#files[@]} -ge 1 ] || { echo "conflicts.jsonl 이 없다: $*" >&2; exit 2; }
cat "${files[@]}" | jq -sr --slurpfile g "$gold" '
  def k: [.law, .a, .a_mod, .b_law, .b, .b_mod] | join("|");
  ($g | map({key: k, value: .label}) | from_entries) as $lab
  | map({grade, key: ([.a.law, .a.art, .a.mod, .b.law, .b.art, .b.mod] | join("|"))})
  | map(. + {label: ($lab[.key] // "판정 없음")}) as $rows
  | ($rows | map(select(.label == "진짜")) | length) as $t
  | ($rows | map(select(.label == "오탐")) | length) as $f
  | ($rows | sort_by(.grade) | group_by(.grade) | map("\(.[0].grade) \(length)") | join(", ")) as $by
  | "보고 \($rows | length)건 (\(if $by == "" then "없음" else $by end))",
    "정답셋 진짜 \($t)건, 오탐 \($f)건, 판정 없음 \(($rows | length) - $t - $f)건",
    "판정된 것의 정밀도 \(if $t + $f == 0 then "해당 없음" else "\($t)/\($t + $f)" end)"'
