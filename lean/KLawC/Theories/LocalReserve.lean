import KLawC.Core.Deontic
import KLawC.Core.Readings
/-!
# 조례의 법률유보: 지방자치법 제28조제1항 단서 (손으로 씀, #212)

제28조제1항: "지방자치단체는 법령의 범위에서 그 사무에 관하여 조례를 제정할 수 있다. 다만, 주민의 권리 제한
또는 의무 부과에 관한 사항이나 벌칙을 정할 때에는 법률의 위임이 있어야 한다."
제29조: 규칙은 "법령 또는 조례의 범위에서" 정한다.

자치법규의 의무·금지 한 문장을 `Clause` 로 적는다. 누가 받는가(`Addr`)와 위임 근거가 있는가는 생성기의
어휘 표와 인용 표가 정한다(`ksem/ksemcheck.py` 의 `LOCAL_ADDR_*`, `local_basis`). 그 분류가 맞는지는 이 파일이
증명하지 않는다. 이 파일이 증명하는 것은, 분류가 주어졌을 때 단서를 지키는지의 판정이 읽기마다 어떻게
갈리는지다.

해석이 갈리는 네 곳은 고르지 않고 매개변수(`Reading`)로 남긴다(AGENTS.md 규칙 3).
- 수익·계약 관계의 상대방(지원을 받는 사람, 수탁자, 사용 허가를 받은 사람)에게 지우는 의무도 "주민의 의무 부과"인가.
- 제1조(목적)가 든 상위 법령("「갑법」에서 위임된 사항", "「갑법」에 따라")을 조마다의 위임 근거로 볼 것인가.
- "노력하여야 한다", "협조하여야 한다" 같은 훈시 문장도 의무 부과인가.
- 어휘 표가 모르는 사람 주어("민원인", "방문객")를 주민으로 볼 것인가. 모르는 것을 "주민 아님"으로 고르지 않는다(PR #248 리뷰).

(벌칙은 과태료 상한 검사(`Core/Fine.lean`)와 벌칙 위임 검사가 맡는다. 여기서는 의무·금지만 본다.)
-/
namespace KLawC.LocalReserve
open KLawC.Deontic

/-- 규범을 받는 쪽. -/
inductive Addr
  /-- 주민·사인 일반 ("누구든지", "주민", "…하는 자", 소유자, 사업자, 이용자 …) -/
  | resident
  /-- 수익·계약 관계의 상대방 (지원대상자, 수탁자, 신청인, 사용 허가를 받은 자 …) -/
  | benef
  /-- 행정 내부 (공무원, 출납원, 위원회, 의원, 기관 …): 단서의 대상이 아니다 -/
  | official
  /-- 어휘 표가 모르는 주어 ("민원인", "방문객", "관리자" …): 주민일 수도 아닐 수도 있다 -/
  | other
  /-- 사람이 아닌 주어 (계획·장부·기금 …): 단서의 대상이 아니다 -/
  | thing
  deriving DecidableEq, Repr

structure Clause where
  mod : Mod
  addr : Addr
  /-- 그 조가 상위 법령을 인용한다 (조례: 법령, 규칙: 법령 또는 조례) -/
  artBasis : Bool
  /-- 제1조(목적)가 상위 법령을 든다 -/
  purposeBasis : Bool
  /-- 훈시 문장 ("노력하여야", "협조하여야", "적극 …하여야") -/
  hortatory : Bool
  /-- 조례가 인용한(조 안 또는 제1조) 법령에 "조례로 정한다/정하는" 위임 조가 있다 (#249) -/
  lawDelegates : Bool := false
  deriving DecidableEq, Repr

structure Reading where
  benefIsResident : Bool
  purposeDelegates : Bool
  hortatoryBinds : Bool
  otherIsResident : Bool
  deriving DecidableEq, Repr

def readings : List Reading :=
  [false, true].flatMap fun b => [false, true].flatMap fun p => [false, true].flatMap fun o =>
    [false, true].map fun u => ⟨b, p, o, u⟩

/-- 가장 엄한 읽기: 수익 상대방도 주민, 제1조 선언은 근거가 아님, 훈시도 의무, 모르는 주어도 주민. -/
def strict : Reading := ⟨true, false, true, true⟩

def burdens (c : Clause) : Bool := c.mod == .obl || c.mod == .proh || c.mod == .nopower

def onResident (r : Reading) (c : Clause) : Bool :=
  c.addr == .resident || (r.benefIsResident && c.addr == .benef) || (r.otherIsResident && c.addr == .other)

def binds (r : Reading) (c : Clause) : Bool := !c.hortatory || r.hortatoryBinds

def delegated (r : Reading) (c : Clause) : Bool :=
  c.artBasis || c.lawDelegates || (r.purposeDelegates && c.purposeBasis)

/-- 단서를 지킨다: 주민에게 구속력 있는 의무·금지를 지우지 않거나, 위임 근거가 있다. -/
def reserved (r : Reading) (c : Clause) : Bool :=
  !(burdens c && onResident r c && binds r c) || delegated r c

/-! ## 일반 정리 (생성 코드는 `decide` 결과에 이것을 적용만 한다) -/

/-- 행정 내부를 받는 쪽으로 한 문장은 어떤 읽기에서도 단서에 걸리지 않는다. -/
theorem official_reserved (c : Clause) (h : c.addr = .official) (r : Reading) : reserved r c = true := by
  simp [reserved, onResident, h]

/-- 그 조에 위임 근거 인용이 있으면 어떤 읽기에서도 단서를 지킨다. -/
theorem basis_reserved (c : Clause) (h : c.artBasis = true) (r : Reading) : reserved r c = true := by
  simp [reserved, delegated, h]

/-- 인용한 법령에 조례 위임 조가 있으면 어떤 읽기에서도 단서를 지킨다 (#249). -/
theorem law_delegates_reserved (c : Clause) (h : c.lawDelegates = true) (r : Reading) : reserved r c = true := by
  simp [reserved, delegated, h]

/-- 사람이 아닌 주어는 어떤 읽기에서도 단서에 걸리지 않는다. -/
theorem thing_reserved (c : Clause) (h : c.addr = .thing) (r : Reading) : reserved r c = true := by
  simp [reserved, onResident, h]

/-- 허용은 의무 부과가 아니다. -/
theorem perm_reserved (c : Clause) (h : c.mod = .perm) (r : Reading) : reserved r c = true := by
  simp [reserved, burdens, h]

/-- 가장 엄한 읽기에서 지키면 모든 읽기에서 지킨다. 그래서 "어떤 읽기에서 어긋남"은 엄한 읽기 하나로 판정된다. -/
theorem strict_least (c : Clause) (h : reserved strict c = true) (r : Reading) : reserved r c = true := by
  rcases c with ⟨m, a, ab, pb, ho, ld⟩
  rcases r with ⟨b, p, o, u⟩
  cases ab <;> cases ld
  · cases a <;> cases m <;> cases ho <;>
      simp_all [reserved, strict, burdens, onResident, binds, delegated]
  · simp [reserved, delegated]
  · simp [reserved, delegated]
  · simp [reserved, delegated]

/-- 주민에게 지우는 구속력 있는 의무·금지에 근거 인용·법령 위임 조·제1조 선언이 모두 없으면, 모든 읽기에서 어긋난다. -/
theorem resident_unbased (c : Clause) (hb : burdens c = true) (ha : c.addr = .resident)
    (h0 : c.artBasis = false) (h1 : c.purposeBasis = false) (h2 : c.hortatory = false)
    (h3 : c.lawDelegates = false) (r : Reading) :
    reserved r c = false := by
  simp [reserved, onResident, binds, delegated, ha, h0, h1, h2, h3, hb]

/-- 읽기 목록이 네 매개변수의 모든 조합이다 (목록에 대한 판정이 곧 모든 읽기에 대한 판정). -/
theorem readings_complete (r : Reading) : r ∈ readings := by
  rcases r with ⟨b, p, o, u⟩
  cases b <;> cases p <;> cases o <;> cases u <;> decide

/-- 생성 코드용: 목록 위의 Bool 판정에서 모든 읽기에 대한 명제로. -/
theorem all_unreserved (c : Clause) (h : readings.all (fun r => !reserved r c) = true) (r : Reading) :
    reserved r c = false := by
  have := forall_readings readings (fun r => !reserved r c) h r (readings_complete r)
  simpa using this

end KLawC.LocalReserve
