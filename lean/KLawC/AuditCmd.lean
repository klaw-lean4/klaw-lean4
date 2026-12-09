import Lean
/-! `#audit_axioms` 명령 정의. 실행은 `Audit.lean`(모든 모듈을 import한 뒤)에서 한다. -/
open Lean Elab Command

elab "#audit_axioms" : command => do
  let env ← getEnv
  let allowed : List Name := [``propext, ``Classical.choice, ``Quot.sound]
  let mut n : Nat := 0
  let mut bad : Array (Name × Array Name) := #[]
  let inKLawC (nm : Name) : Bool :=
    match env.getModuleIdxFor? nm with
    | none => true
    | some idx =>
      match env.header.moduleNames[idx.toNat]? with
      | some m => (`KLawC).isPrefixOf m
      | none => (`KLawC).isPrefixOf nm
  let names := env.constants.fold (fun acc nm _ =>
    if (inKLawC nm || (`KLawC).isPrefixOf nm) && (!nm.isInternal || isPrivateName nm) then acc.push nm else acc) (#[] : Array Name)
  for name in names do
    do
      n := n + 1
      let axs ← collectAxioms name
      let extra := axs.filter (fun a => !allowed.contains a)
      if !extra.isEmpty then bad := bad.push (name, extra)
  if bad.isEmpty then
    logInfo m!"axiom audit ok: {n} declarations"
  else
    throwError m!"axiom audit FAILED: {bad.toList}"

