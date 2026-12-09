import KLaw.Text.Constitution

/-!
# 발견 5. 헌법 제128조 제2항의 두 단계 우회 (괴델식)

> 대통령의 임기연장 또는 중임변경을 위한 헌법개정은 그 헌법개정 제안 당시의 대통령에 대하여는 효력이 없다.

Lexifina `Godel/` 의 핵심 의미론을 따른다: **개정은 그 개정이 제안된 시점에 시행 중인 헌법으로 판단한다.**
그렇다면 제128조 제2항은 제128조 제2항 자신의 개정도 지배한다.

1단계: 제128조 제2항을 삭제하는 개정. 임기를 건드리지 않으므로 문언상 "임기연장을 위한" 개정이 아니다.
2단계: 임기를 늘리는 개정. 이제 제128조 제2항이 없으므로 현직 대통령에게도 효력이 있다.

이 우회가 막히는지는 "위한"을 어떻게 읽느냐에 달렸다. 세 가지 해석을 나란히 둔다. 어느 해석이 맞는지는 이
파일이 정하지 않는다(헌법재판소 결정례가 없다).

두 단계 모두 국회 재적 3분의 2 와 국민투표(제130조)를 거쳐야 한다. 그러니 이것은 쿠데타 경로가 아니라
"국민이 두 번 동의하면 문언의 안전장치가 사라진다"는 텍스트의 구조적 사실이다.

단순화: 임기 연장만 다룬다(중임 변경은 같은 구조). 국회·국민투표 절차는 통과했다고 가정한다.
-/

namespace KLaw.Amend

structure Const where
  /-- 제128조 제2항이 시행 중인가 -/
  has128_2 : Bool
  /-- 대통령 임기(년) -/
  term : Nat
  /-- 제128조 제2항의 보호를 계속 받는 대통령들 (목적론적 해석에서만 쓰인다) -/
  shielded : List Nat
  deriving DecidableEq, Repr

structure State where
  const : Const
  /-- 현직 대통령 -/
  incumbent : Nat
  /-- 현직 대통령의 임기(년) -/
  incumbentTerm : Nat
  deriving DecidableEq, Repr

inductive Change where
  | setTerm (n : Nat)
  | repeal128_2
  deriving DecidableEq, Repr

abbrev Amendment := List Change

inductive Reading where
  /-- 문언: 임기 조항을 실제로 바꾸는 개정만 "임기연장을 위한" 개정이다 -/
  | literal
  /-- 목적론: 제128조 제2항을 없애는 개정도 임기연장을 "위한" 것으로 보아, 제안 당시 대통령에게는 효력이 없다
  (그 대통령은 계속 보호된다) -/
  | purposive
  /-- 자기보호: 제128조 제2항은 자신의 삭제를 금지한다 (헌법개정의 한계) -/
  | selfProtecting
  deriving DecidableEq, Repr

def extends? (c : Const) : Amendment → Bool
  | a => a.any fun | .setTerm n => decide (c.term < n) | _ => false

def repeals? (a : Amendment) : Bool := a.contains .repeal128_2

/-- "임기연장을 위한" 개정인가. -/
def forExtension (rd : Reading) (c : Const) (a : Amendment) : Bool :=
  extends? c a || (rd == .purposive && repeals? a)

def applyConst (c : Const) : Amendment → Const
  | [] => c
  | .setTerm n :: rest => applyConst { c with term := n } rest
  | .repeal128_2 :: rest => applyConst { c with has128_2 := false } rest

/-- 개정 하나. 위법하면 `none`. 판단은 모두 **개정 전** 헌법(`s.const`)으로 한다. -/
def amend (rd : Reading) (s : State) (a : Amendment) : Option State :=
  if rd == .selfProtecting && s.const.has128_2 && repeals? a then none else
  let c' := applyConst s.const a
  let blocked := (s.const.has128_2 && forExtension rd s.const a) || s.const.shielded.contains s.incumbent
  let c'' := if rd == .purposive && s.const.has128_2 && repeals? a
             then { c' with shielded := s.incumbent :: c'.shielded } else c'
  some { const := c'', incumbent := s.incumbent,
         incumbentTerm := if blocked then s.incumbentTerm else c'.term }

def amendAll (rd : Reading) (s : State) : List Amendment → Option State
  | [] => some s
  | a :: as => (amend rd s a).bind (amendAll rd · as)

/-- 1987년 헌법: 제128조 제2항 있음, 단임 5년. 현직 대통령 1번. -/
def now : State := ⟨⟨true, 5, []⟩, 1, 5⟩

def extend8 : Amendment := [.setTerm 8]
def repeal : Amendment := [.repeal128_2]

/-- 한 번에 연장하면 어느 해석에서도 현직 대통령에게는 효력이 없다. -/
theorem direct_blocked : ∀ rd ∈ [Reading.literal, .purposive, .selfProtecting],
    (amendAll rd now [extend8]).map (·.incumbentTerm) = some 5 := by decide

/-- 삭제와 연장을 한 개정안에 묶어도 막힌다: 판단 기준은 개정 전 헌법이다. -/
theorem bundled_blocked : ∀ rd ∈ [Reading.literal, .purposive],
    (amendAll rd now [[.repeal128_2, .setTerm 8]]).map (·.incumbentTerm) = some 5 := by decide

/-- **문언 해석에서는 두 단계로 우회된다.** 먼저 제128조 제2항을 지우고, 다음에 임기를 늘리면 현직 대통령의
임기가 8년이 된다. -/
theorem two_step_literal :
    (amendAll .literal now [repeal, extend8]).map (·.incumbentTerm) = some 8 := by decide

/-- 목적론적 해석에서는 막힌다: 1단계 삭제가 현직 대통령에게는 효력이 없으므로 2단계에서도 보호된다. -/
theorem two_step_purposive :
    (amendAll .purposive now [repeal, extend8]).map (·.incumbentTerm) = some 5 := by decide

/-- 자기보호 해석에서는 1단계 자체가 위법이다. -/
theorem two_step_selfProtecting : amendAll .selfProtecting now [repeal, extend8] = none := by decide

/-- 목적론적 해석의 대가: 그 대통령이 물러난 뒤 다음 대통령에게는 늘어난 임기가 그대로 적용된다.
즉 이 해석은 "제안 당시의 대통령"만 지키고, 제128조 제2항이 영구히 사라지는 것은 막지 못한다. -/
theorem purposive_next_president :
    ((amendAll .purposive now [repeal]).map fun s => s.const.has128_2) = some false := by decide

end KLaw.Amend
