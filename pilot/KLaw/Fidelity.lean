import KLaw.Rules

/-!
# 번역 충실도 검사 1: 역번역

형식화된 규칙을 AI 가 아니라 고정된 템플릿으로 한국어로 되돌리고, 그 문구가 원문에 (띄어쓰기를 무시하고)
글자 그대로 들어 있는지 확인한다. 규칙을 잘못 옮기면(예: 과반수를 3분의 2로, 재적을 출석으로) 문구가
원문에서 사라지므로 빌드가 실패한다.

이 검사는 커널 증명이 아니라 컴파일 시점의 실행 검사(`#guard`)다. 무엇을 잡고 무엇을 못 잡는지:
* 잡는다: 비율, 기준(재적/출석/선거권자/투표자), 요건 종류(출석/찬성)를 잘못 옮긴 경우,
  한 항에 대상별 정족수가 여럿 있을 때(`phrasesInSentence`) 정족수를 맞바꾼 경우.
* 못 잡는다: 규칙을 엉뚱한 조문에 붙인 경우, 원문 자체가 틀린 경우, 해석의 선택 문제,
  `VoteRule` 이 다루지 않는 발의 요건(제63조 제2항·제65조 제2항의 발의 정족수 등)의 누락.
-/

namespace KLaw

def Basis.ko : Basis → String
  | .enrolled => "재적의원"
  | .present => "출석의원"
  | .electorate => "국회의원선거권자"
  | .voters => "투표자"

def Frac.ko (f : Frac) : String :=
  if f == Frac.majority then "과반수"
  else s!"{f.den}분의 {f.num}" ++ (if f.strict then " 초과" else " 이상")

/-- 출석 요건의 동사: 국민투표는 "투표", 국회는 "출석". -/
def attendVerb : Basis → String
  | .electorate => "투표"
  | _ => "출석"

def Req.koAttend (r : Req) : String := s!"{r.basis.ko} {r.frac.ko}의 {attendVerb r.basis}"
def Req.koApprove (r : Req) : String := s!"{r.basis.ko} {r.frac.ko}의 찬성"

/-- 규칙 전체의 역번역. -/
def VoteRule.ko (r : VoteRule) : String :=
  match r.attend with
  | none => r.approve.koApprove
  | some a => s!"{a.koAttend}과 {r.approve.koApprove}"

/-- 공백 문자 판정(일반 공백, 탭, 줄바꿈, 캐리지 리턴, 전각 공백). -/
def isBlank (c : Char) : Bool :=
  c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\u3000'

/-- 공백·줄바꿈 무시. -/
def squash (s : String) : List Char := s.toList.filter (!isBlank ·)

def isInfix : List Char → List Char → Bool
  | [], _ => true
  | _, [] => false
  | p, c :: cs => (p.isPrefixOf (c :: cs)) || isInfix p cs

/-- 역번역한 각 요건 문구가 원문에 들어 있다. -/
def phrasesIn (r : VoteRule) (a : Text.Article) : Bool :=
  let q := squash a.quote
  isInfix (squash r.approve.koApprove) q &&
  (match r.attend with
   | none => true
   | some a0 => isInfix (squash a0.koAttend) q)

/-- 번호 표기(`제N조`·`제N항`·`제N호`·`제N목`)로 끝나는 조각 뒤의 마침표는 문장 경계가 아니다. -/
def isNumberMark (frag : String) : Bool :=
  let isDigitChar (c : Char) : Bool :=
    c == '0' || c == '1' || c == '2' || c == '3' || c == '4' ||
    c == '5' || c == '6' || c == '7' || c == '8' || c == '9'
  match (squash frag).reverse with
  | c :: rest =>
    if c == '조' || c == '항' || c == '호' || c == '목' then
      match rest.dropWhile isDigitChar with
      | '제' :: _ => true
      | _ => false
    else false
  | [] => false

/-- 마침표를 문장 경계로 본 조각 목록. 번호 표기 뒤의 마침표는 앞 조각에 다시 붙인다. -/
def sentenceParts (s : String) : List String :=
  let rec merge : List String → List String
    | [] => []
    | [x] => [x]
    | x :: (y :: ys) =>
      if isNumberMark x then
        match merge (y :: ys) with
        | z :: zs => (x ++ "." ++ z) :: zs
        | [] => [x]
      else
        x :: merge (y :: ys)
  merge (s.splitOn ".")

/-- 원문을 마침표 기준 문장으로 나누고(`sentenceParts`), `subjectCue` 를 포함한 문장 안에
역번역 요건 문구가 모두 들어 있는지 확인한다. 한 항 안에 대상별 정족수가 여럿 적힌 조문
(예: 헌법 제65조 제2항 본문·단서)에서 정족수 맞바꿈을 잡는다. -/
def phrasesInSentence (subjectCue : String) (r : VoteRule) (a : Text.Article) : Bool :=
  let cue := squash subjectCue
  let approve := squash r.approve.koApprove
  let attend? := r.attend.map (fun q => squash q.koAttend)
  (sentenceParts a.quote).any fun sent =>
    let s := squash sent
    isInfix cue s && isInfix approve s &&
    (match attend? with
     | none => true
     | some att => isInfix att s)

open Text

-- 출석 요건이 원문에 적혀 있는 규칙: 두 문구 모두 확인
#guard phrasesIn general c49
#guard phrasesIn general a109
#guard phrasesIn reVote c53_4
#guard phrasesIn referendum c130_2
-- 찬성 요건만 적힌 규칙: 출석 요건은 해석(approveOnly)이 덧붙인 것이므로 replacesAll 쪽으로 확인
#guard phrasesIn (dismissal .replacesAll) c63_2
#guard phrasesIn (expel .replacesAll) c64_3
#guard phrasesIn (martialLawLift .replacesAll) c77_5
#guard phrasesIn (amendVote .replacesAll) c130_1
#guard phrasesIn (impeach .replacesAll .byOffice .other) c65_2
#guard phrasesIn (impeach .replacesAll .byOffice .president) c65_2
#guard phrasesIn (impeach .replacesAll .byOffice .actingMinister) c65_2
#guard phrasesIn (impeach .replacesAll .asPresident .actingMinister) c65_2
#guard phrasesIn (impeach .replacesAll .byOffice .actingPrimeMinister) c65_2
#guard phrasesIn (impeach .replacesAll .asPresident .actingPrimeMinister) c65_2
-- 제65조 제2항 본문(일반)과 단서(대통령)의 대상-정족수 짝 확인
#guard phrasesInSentence "제1항의 탄핵소추는" (impeach .replacesAll .byOffice .other) c65_2
#guard phrasesInSentence "대통령에 대한 탄핵소추는" (impeach .replacesAll .byOffice .president) c65_2
-- 권한대행(총리·국무위원)의 두 해석도 본문·단서 짝으로 고정한다
#guard phrasesInSentence "제1항의 탄핵소추는" (impeach .replacesAll .byOffice .actingPrimeMinister) c65_2
#guard phrasesInSentence "대통령에 대한 탄핵소추는" (impeach .replacesAll .asPresident .actingPrimeMinister) c65_2
#guard phrasesInSentence "제1항의 탄핵소추는" (impeach .replacesAll .byOffice .actingMinister) c65_2
#guard phrasesInSentence "대통령에 대한 탄핵소추는" (impeach .replacesAll .asPresident .actingMinister) c65_2
#guard !phrasesInSentence "대통령에 대한 탄핵소추는" (impeach .replacesAll .byOffice .actingPrimeMinister) c65_2
#guard !phrasesInSentence "제1항의 탄핵소추는" (impeach .replacesAll .asPresident .actingMinister) c65_2

-- 일부러 틀린 형식화는 걸러진다 (검사가 실제로 무언가를 잡는지 확인하는 음성 대조군)
#guard !phrasesIn ⟨none, ⟨Frac.majority, .enrolled⟩⟩ c64_3          -- 제명을 과반수로 잘못 옮김
#guard !phrasesIn ⟨none, ⟨Frac.twoThirds, .present⟩⟩ c130_1         -- 재적을 출석으로 잘못 옮김
#guard !phrasesIn ⟨some (maj .enrolled), maj .voters⟩ c130_2        -- 국민투표 출석 기준을 재적으로
-- 탄핵 정족수 맞바꿈 음성 대조군: 본문·단서의 대상과 정족수를 뒤바꾸면 걸러진다
#guard !phrasesInSentence "대통령에 대한 탄핵소추는" (impeach .replacesAll .byOffice .other) c65_2
#guard !phrasesInSentence "제1항의 탄핵소추는" (impeach .replacesAll .byOffice .president) c65_2
-- 공백 정규화 확인: 탭·줄바꿈·전각 공백도 무시한다
#guard squash "재적의원\t과반수의\n찬성\r\u3000" == squash "재적의원 과반수의 찬성"
-- 항 번호 뒤 마침표(`제2항.`)는 문장 경계로 자르지 않는다
#guard phrasesInSentence "대통령에 대한 탄핵소추는" (impeach .replacesAll .byOffice .president)
  ⟨"시험", "대통령에 대한 탄핵소추는 국회재적의원 과반수의 발의와 제2항. 국회재적의원 3분의 2 이상의 찬성이 있어야 한다."⟩
#guard !phrasesInSentence "대통령에 대한 탄핵소추는" (impeach .replacesAll .byOffice .other)
  ⟨"시험", "대통령에 대한 탄핵소추는 국회재적의원 과반수의 발의와 제2항. 국회재적의원 3분의 2 이상의 찬성이 있어야 한다."⟩

/-- info: "재적의원 과반수의 출석과 출석의원 과반수의 찬성" -/
#guard_msgs in #eval general.ko
/-- info: "재적의원 3분의 2 이상의 찬성" -/
#guard_msgs in #eval (impeach .replacesAll .asPresident .actingPrimeMinister).ko

end KLaw
