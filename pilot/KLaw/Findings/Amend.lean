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

단순화: 1987년 단임 5년 헌법(`now`)에서 임기 연장만 다룬다(중임 변경은 같은 구조). 국회·국민투표 절차는 통과했다고 가정한다.
모델 범위 경계(`#784`): `Const.shielded` 는 목적론적 해석에서 제128조 제2항을 순폐지(`netRepeals?`)할 때 제안 당시 현직을 영구 보호하기 위해 기록된다. 제128조 제2항을 유지한 채 직접 임기만 연장(`[extend8]`)한 뒤 후임을 거쳐 전임자가 다시 취임(`1 → 2 → 1`)하는 다선 재집권 경로는 단임제 기본 모델 밖이므로 `shielded` 대상이 아니며, 현직 자기 교체(`newId == s.incumbent`)만 세 해석 공통 불변식으로 차단한다.
-/

namespace KLaw.Amend

structure Const where
  /-- 제128조 제2항이 시행 중인가 -/
  has128_2 : Bool
  /-- 대통령 임기(년) -/
  term : Nat
  /-- 제128조 제2항의 보호를 계속 받는 대통령들과 보호 확정 당시 임기 상한 `(대통령 ID, 상한 임기)`
  (목적론적 해석에서만 쓰인다) -/
  shielded : List (Nat × Nat)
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
  | restore128_2
  deriving DecidableEq, Repr

abbrev Amendment := List Change

inductive Reading where
  /-- 문언: 임기 조항을 실제로 바꾸는 개정만 "임기연장을 위한" 개정이다 -/
  | literal
  /-- 목적론: 제128조 제2항을 없애는 개정도 임기연장을 "위한" 것으로 보아, 제안 당시 대통령에게는 효력이 없다
  (그 대통령은 계속 보호된다. 단순화: 보호 목록 `shielded` 는 대통령 식별자와 보호 확정 당시 임기 상한을
  함께 영구 기록하므로, 보호 대상이 재취임해도 연장된 임기를 받지 않는다) -/
  | purposive
  /-- 자기보호: 제128조 제2항은 자신의 삭제를 금지한다 (헌법개정의 한계) -/
  | selfProtecting
  deriving DecidableEq, Repr

def applyConst (c : Const) : Amendment → Const
  | [] => c
  | .setTerm n :: rest => applyConst { c with term := n } rest
  | .repeal128_2 :: rest => applyConst { c with has128_2 := false } rest
  | .restore128_2 :: rest => applyConst { c with has128_2 := true } rest

def setsTerm? (a : Amendment) : Bool := a.any fun | .setTerm _ => true | _ => false

/-- 개정안의 최종 임기가 0년인가. 한 개정안 안의 중간 값(`[.setTerm 0, .setTerm 5]`)은
최종 문언이 아니므로 보지 않는다(`bundled_net_reduction` 과 같은 순효과 기준). -/
def finalZeroTerm? (s : State) (a : Amendment) : Bool :=
  setsTerm? a && (applyConst s.const a).term == 0

def extends? (s : State) (a : Amendment) : Bool :=
  let c' := applyConst s.const a
  setsTerm? a && decide (s.incumbentTerm < c'.term || s.const.term < c'.term)

/-- 개정안의 순효과로 제128조 제2항이 사라지는가. 한 개정안 안에서 삭제와 복원을 함께 하면
(`[.repeal128_2, .restore128_2]`) 최종 문언은 그대로이므로 삭제가 아니다. 목록 순서가 아니라
최종 문언으로 판단한다. -/
def netRepeals? (s : State) (a : Amendment) : Bool :=
  s.const.has128_2 && !(applyConst s.const a).has128_2

/-- "임기연장을 위한" 개정인가. -/
def forExtension (rd : Reading) (s : State) (a : Amendment) : Bool :=
  extends? s a || (rd == .purposive && netRepeals? s a)

/-- 개정 하나. 위법하면 `none`. 판단은 모두 **개정 전** 상태(`s`)로 한다.
임기 0년 개정(`setTerm 0`)은 허용하지 않는다. -/
def amend (rd : Reading) (s : State) (a : Amendment) : Option State :=
  if finalZeroTerm? s a then none else
  if rd == .selfProtecting && netRepeals? s a then none else
  let c' := applyConst s.const a
  let extInc := setsTerm? a && decide (s.incumbentTerm < c'.term)
  let isShielded := (s.const.shielded.lookup s.incumbent).isSome
  let blocked := (s.const.has128_2 && forExtension rd s a) || (isShielded && extInc)
  let c'' := if rd == .purposive && netRepeals? s a then
               match c'.shielded.lookup s.incumbent with
               | some _ => c'
               | none => { c' with shielded := (s.incumbent, s.incumbentTerm) :: c'.shielded }
             else c'
  some { const := c'', incumbent := s.incumbent,
         incumbentTerm := if !setsTerm? a || (blocked && extInc) then s.incumbentTerm else c'.term }

/-- 모든 단계가 성립해야 결과를 돌려주는 엄격한 일괄 적용. -/
def amendAll (rd : Reading) (s : State) : List Amendment → Option State
  | [] => some s
  | a :: as => (amend rd s a).bind (amendAll rd · as)

/-- 단계별로 확정하고, 처음 위법한 개정을 만나면 직전 확정 상태와 실패한 개정을 함께 돌려준다. -/
def amendSteps (rd : Reading) (s : State) : List Amendment → State × Option Amendment
  | [] => (s, none)
  | a :: as =>
    match amend rd s a with
    | some s' => amendSteps rd s' as
    | none => (s, some a)

/-- 현직 대통령 교체: 새 대통령의 임기는 현재 헌법의 임기(`const.term`)를 따르되,
`shielded` 에 영구 귀속된 대통령이 재취임하는 경우에는 보호 확정 당시 임기 상한을 넘지 못한다.
단, `newId == s.incumbent` 이면 자기 교체이므로 상태를 그대로 반환한다. 이 가드가 없으면
현직 임기 5년 차단 상태에서 헌법 임기 8년(`const.term = 8`)을 가진 채 같은 ID로 교체해
임기 상한을 우회할 수 있다. -/
def nextPresident (s : State) (newId : Nat) : State :=
  if newId == s.incumbent then s
  else
    let term := match s.const.shielded.lookup newId with
      | some cap => min cap s.const.term
      | none => s.const.term
    { s with incumbent := newId, incumbentTerm := term }

/-- 현직과 같은 ID로의 교체는 상태를 바꾸지 않는다. -/
theorem nextPresident_same_id (s : State) : nextPresident s s.incumbent = s := by
  simp [nextPresident]

#guard KLaw.Text.c128_2.quote == "대통령의 임기연장 또는 중임변경을 위한 헌법개정은 그 헌법개정 제안 당시의 대통령에 대하여는 효력이 없다."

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

/-- 8년 연장 후 7년으로 낮춰도 제128조 제2항을 지우지 않았다면 세 해석 모두에서 현직 임기는 5년으로 묶인다. -/
theorem extend_then_reduce_blocked : ∀ rd ∈ [Reading.literal, .purposive, .selfProtecting],
    (amendAll rd now [[.setTerm 8], [.setTerm 7]]).map (·.incumbentTerm) = some 5 := by decide

/-- 8년 연장 후 제128조 제2항을 폐지해도 문언·목적론 해석에서 기존 현직 임기는 5년으로 남는다. -/
theorem extend_then_repeal_blocked : ∀ rd ∈ [Reading.literal, .purposive],
    (amendAll rd now [[.setTerm 8], [.repeal128_2]]).map (·.incumbentTerm) = some 5 := by decide +kernel

/-- 한 개정안 안에서 순감축이면 연장 차단 대상이 아니다. -/
theorem bundled_net_reduction :
    (amendAll .literal now [[.setTerm 8, .setTerm 4]]).map (·.incumbentTerm) = some 4 := by decide +kernel

/-- 목적론 해석에서 폐지와 단축을 한 개정안에 묶어도, 단축은 연장이 아니므로 현직에게 그대로 적용된다. -/
theorem purposive_bundled_shortening :
    (amendAll .purposive now [[.repeal128_2, .setTerm 4]]).map (·.incumbentTerm) = some 4 := by decide

/-- `amendSteps` 는 자기보호 해석에서 `[extend8, repeal]` 중 먼저 성립한 연장 개정을 소실시키지 않는다. -/
theorem extend_then_repeal_selfProtecting_preserves :
    let (s, err) := amendSteps .selfProtecting now [extend8, repeal]
    s.const.term = 8 ∧ s.incumbentTerm = 5 ∧ err = some repeal := by decide

/-- 목적론 해석에서 제128조 제2항을 폐지하고 임기를 연장한 뒤 다음 대통령으로 교체하면 늘어난 임기가 적용된다. -/
theorem purposive_next_president_gets_extended :
    ((amendAll .purposive now [repeal, extend8]).map (fun s => (nextPresident s 2).incumbentTerm)) = some 8 := by decide

/-- 반대로 보호 목록(`shielded`)에 영구 귀속된 1번 대통령이 후임(2번) 뒤에 재취임하더라도 연장된 8년 임기는 적용되지 않고 기존 5년 상한이 유지된다. -/
theorem purposive_shielded_reinauguration_capped :
    ((amendAll .purposive now [repeal, extend8]).map (fun s => (nextPresident (nextPresident s 2) 1).incumbentTerm)) = some 5 := by decide

/-- INV-10 양성 대조: 보호 상한(`cap = 5`)보다 현행 헌법 임기(`const.term = 3`)가 짧으면
재취임 임기는 더 짧은 현행 헌법 임기를 따른다(`min cap s.const.term` 의 term 측 고정).
기존 `purposive_shielded_reinauguration_capped` 는 `const.term = 8 > cap = 5` 라 `cap` 측만 고정한다. -/
theorem purposive_shielded_reinauguration_capped_by_shorter_term :
    ((amendAll .purposive now [repeal]).bind fun s =>
      (amendAll .literal s [[.setTerm 3]]).map fun s' =>
        (nextPresident (nextPresident s' 2) 1).incumbentTerm) = some 3 := by decide

/-- INV-10 음성 대조: 세 해석 모두 직접 연장(`[setTerm 8]`)은 현직 임기를 5년으로 차단하는데,
그 상태에서 현직과 같은 ID(1번)로 자기 교체(`nextPresident s 1`)를 해도 현직 임기 5년이 유지된다.
가드가 없으면 헌법 임기 `const.term = 8` 이 그대로 현직에 들어가 우회된다. -/
theorem direct_extend_then_same_id_keeps_incumbent_term :
    ∀ rd ∈ [Reading.literal, .purposive, .selfProtecting],
      ((amendAll rd now [extend8]).map fun s => (nextPresident s 1).incumbentTerm) = some 5 := by decide

/-- INV-10 양성 대조: 같은 상태에서 후임(2번)으로의 교체는 늘어난 헌법 임기 8년을 그대로 적용받는다. -/
theorem direct_extend_then_successor_gets_extended :
    ∀ rd ∈ [Reading.literal, .purposive, .selfProtecting],
      ((amendAll rd now [extend8]).map fun s => (nextPresident s 2).incumbentTerm) = some 8 := by decide

/-- 제128조 제2항을 폐지했다가 `restore128_2` 로 복원하면 문언·목적론 해석 모두에서 이후 임기 연장 개정이 다시 차단된다 (INV-10: `two_step_literal` 대조). -/
theorem restore_reblocks_extension : ∀ rd ∈ [Reading.literal, .purposive],
    (amendAll rd now [repeal, [.restore128_2], extend8]).map (·.incumbentTerm) = some 5 := by decide

/-- 보호 대상(1번)을 임기 3년으로 줄인 뒤 헌법 임기를 다시 8년으로 올려도, 그 대통령이 후임(2번) 뒤에
재취임하면 보호 상한 5년으로 묶이고 그 뒤의 10년 연장 개정도 효력이 없다.
`const.term = 8 > incumbentTerm = 3` 인 상태라 재취임 라우팅(`1 → 2 → 1`)이 동일 ID 단락(`nextPresident s 1`)과
다른 값(5 vs 3)을 내므로, 라우팅 되돌림 변이를 이 정리가 고유하게 사살한다. -/
theorem purposive_shielded_return_extend_blocked :
    ((amendAll .purposive now [repeal, [.setTerm 3], [.setTerm 8]]).bind fun s =>
      (amend .purposive (nextPresident (nextPresident s 2) 1) [.setTerm 10]).map (·.incumbentTerm)) = some 5 := by decide

/-- INV-10 양성 대조: 목적론 해석에서 제128조 제2항을 폐지한 뒤 보호 목록(`shielded`)에 오르지 않은
후임(2번)이 취임한 뒤 다시 교체(`2 → 3 → 2`)를 거쳐 재취임해도, 그 대통령은 보호 대상이 아니므로
임기 연장(`[.setTerm 10]`)이 효력을 가진다(`some 10`). `isShielded` 판정을 "폐지 후 목적론 일괄차단"으로
바꾸거나 `nextPresident` 가 모든 후임을 `shielded` 에 등록하면 `some 8` 이 되어 이 정리가 깨진다. -/
theorem purposive_unshielded_successor_reinauguration_extended :
    ((amendAll .purposive now [repeal, extend8]).bind fun s =>
      (amend .purposive (nextPresident (nextPresident (nextPresident s 2) 3) 2) [.setTerm 10]).map (·.incumbentTerm)) = some 10 := by decide

/-- INV-10 음성 대조: 보호 대상(1번)이 이미 `shielded` 에 상한 5년으로 오른 뒤 임기를 3년으로 줄이고
제128조 제2항을 복원했다가 목적론 해석으로 다시 폐지해도, 보호 상한은 최초 확정값 5년으로 유지된다
(재폐지 시 중복 등록으로 상한을 덮어쓰지 않는다). 그 뒤 헌법 임기를 8년으로 올리고 후임(2번)을 거쳐
재취임하면 `min 5 8 = 5` 이지만, 최초 보호상한 보존 가드가 없으면 상한이 3년으로 덮여 `min 3 8 = 3` 이 된다. -/
theorem purposive_shielded_cap_preserved_after_re_repeal :
    ((amendAll .purposive now [repeal, [.setTerm 3], [.setTerm 8], [.restore128_2], repeal]).map fun s =>
      (nextPresident (nextPresident s 2) 1).incumbentTerm) = some 5 := by decide

/-- 복원 뒤 다시 폐지하면 문언 해석의 두 단계 우회가 다시 열린다(복원이 영구 금지가 아님을 대조한다). -/
theorem restore_then_repeal_literal :
    (amendAll .literal now [repeal, [.restore128_2], repeal, extend8]).map (·.incumbentTerm) = some 8 := by decide

/-- 임기 0년 개정은 거부된다. -/
theorem zero_term_rejected : ∀ rd ∈ [Reading.literal, .purposive, .selfProtecting],
    amend rd now [.setTerm 0] = none := by decide

/-- 한 개정안 안에서 제128조 제2항을 지웠다 되살리면 최종 문언이 그대로라, 목적론 해석에서도
보호 목록에 현직이 오르지 않는다. -/
theorem bundled_repeal_restore_no_shield :
    (amend .purposive now [.repeal128_2, .restore128_2]).map
      (fun s => (s.const.has128_2, s.const.shielded, s.incumbentTerm)) = some (true, [], 5) := by
  decide

/-- 같은 묶음은 자기보호 해석에서도 위법이 아니다(순효과로 삭제가 없다).
대조: 삭제만 하면 자기보호 해석에서 위법이다(`two_step_selfProtecting`). -/
theorem bundled_repeal_restore_selfProtecting_ok :
    (amend .selfProtecting now [.repeal128_2, .restore128_2]).map (·.const.has128_2) = some true := by
  decide

/-- 반대로 복원 뒤 삭제로 끝나면 순효과 삭제라 목적론 보호가 선다(순서 대조). -/
theorem bundled_restore_repeal_shielded :
    (amendAll .purposive now [[.restore128_2, .repeal128_2], extend8]).map (·.incumbentTerm)
      = some 5 := by decide

/-- 삭제·복원을 연장과 묶어도 개정 전 헌법이 판단하므로 현직에게는 효력이 없다. -/
theorem bundled_repeal_restore_extend_blocked :
    ∀ rd ∈ [Reading.literal, .purposive, .selfProtecting],
      (amend rd now [.repeal128_2, .restore128_2, .setTerm 8]).map (·.incumbentTerm) = some 5 := by
  decide

/-- 중간 값 0년은 최종 문언이 아니다: `[.setTerm 0, .setTerm 5]` 는 허용되고,
최종값이 0년인 `[.setTerm 5, .setTerm 0]` 은 거부된다. -/
theorem zero_then_five_ok :
    (amend .literal now [.setTerm 0, .setTerm 5]).map (·.const.term) = some 5 ∧
    amend .literal now [.setTerm 5, .setTerm 0] = none := by decide

end KLaw.Amend
