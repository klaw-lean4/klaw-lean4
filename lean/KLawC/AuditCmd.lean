import Lean
/-! `#audit_axioms` 명령 정의. 실행은 `Audit.lean`(모든 모듈을 import한 뒤)에서 한다. -/
open Lean Elab Command

private def hasDeclAncestor (env : Environment) : Name → Bool
  | .anonymous => false
  | .str p _ => (p != .anonymous && env.contains p) || hasDeclAncestor env p
  | .num p _ => (p != .anonymous && env.contains p) || hasDeclAncestor env p

private def hasCompilerTag : Name → Bool
  | .anonymous => false
  | .str p s =>
    s.startsWith "_regBuiltin_" || s.startsWith "_cstage" || s.startsWith "_closed_" ||
    (s.splitOn "___elabRules_").length > 1 || (s.splitOn "___macroRules_").length > 1 ||
    hasCompilerTag p
  | .num p _ => hasCompilerTag p

private def isCompilerAux (env : Environment) (nm : Name) : Bool :=
  if isPrivateName nm then false
  else if !nm.isInternal then false
  else nm.hasMacroScopes || hasCompilerTag nm || hasDeclAncestor env nm

elab "#audit_axioms" : command => do
  let env ← getEnv
  let allowed : List Name := [``propext, ``Classical.choice, ``Quot.sound]
  let mut n : Nat := 0
  let mut bad : Array (Name × Array Name) := #[]
  let mut seen : NameSet := {}
  let mut names : Array Name := #[]
  for h : i in [:env.header.moduleNames.size] do
    let modName := env.header.moduleNames[i]
    let root := modName.getRoot
    let isStdMod := root == `Init || root == `Std || root == `Lean
    let isAuditCmdMod := modName == `KLawC.AuditCmd || modName == `KLaw.AuditCmd
    if !isStdMod then
      if let some md := env.header.moduleData[i]? then
        for nm in md.constNames do
          let skipMetaInit := isAuditCmdMod && hasCompilerTag nm
          if !skipMetaInit && !seen.contains nm then
            seen := seen.insert nm
            names := names.push nm
  names := env.constants.foldStage2 (fun acc nm _ =>
    if !seen.contains nm then acc.push nm else acc) names
  for name in names do
    if !isCompilerAux env name then
      n := n + 1
    let axs ← collectAxioms name
    let extra := axs.filter (fun a => !allowed.contains a)
    if !extra.isEmpty then bad := bad.push (name, extra)
  if bad.isEmpty then
    logInfo m!"axiom audit ok: {n} declarations"
  else
    throwError m!"axiom audit FAILED: {bad.toList}"

