import Lean
/-! `#audit_axioms` 명령 정의. 실행은 `Audit.lean`(모든 모듈을 import한 뒤)에서 한다. -/
open Lean Elab Command

elab "#audit_axioms" : command => do
  let env ← getEnv
  let allowed : List Name := [``propext, ``Classical.choice, ``Quot.sound]
  let mut n : Nat := 0
  let mut bad : Array (Name × Array Name) := #[]
  let keep (nm : Name) : Bool := !nm.isInternal || isPrivateName nm
  let mut seen : NameSet := {}
  let mut names : Array Name := #[]
  for h : i in [:env.header.moduleNames.size] do
    let modName := env.header.moduleNames[i]
    let inKLawCMod := (`KLawC).isPrefixOf modName
    let root := modName.getRoot
    let isStdMod := root == `Init || root == `Std || root == `Lean
    if inKLawCMod || !isStdMod then
      if let some md := env.header.moduleData[i]? then
        for nm in md.constNames do
          if (inKLawCMod || (`KLawC).isPrefixOf nm) && keep nm && !seen.contains nm then
            seen := seen.insert nm
            names := names.push nm
  names := env.constants.foldStage2 (fun acc nm _ =>
    if keep nm && !seen.contains nm then acc.push nm else acc) names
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

