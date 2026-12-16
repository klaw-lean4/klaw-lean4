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

private def onlyCommentsOrWs : List Char → Bool → Nat → Bool
  | [], _, depth => depth == 0
  | '\n' :: cs, true, 0 => onlyCommentsOrWs cs false 0
  | _ :: cs, true, 0 => onlyCommentsOrWs cs true 0
  | '/' :: '-' :: cs, false, depth => onlyCommentsOrWs cs false (depth + 1)
  | '-' :: '/' :: cs, false, depth + 1 => onlyCommentsOrWs cs false depth
  | '-' :: '-' :: cs, false, 0 => onlyCommentsOrWs cs true 0
  | c :: cs, false, 0 => c.isWhitespace && onlyCommentsOrWs cs false 0
  | _ :: cs, _, depth + 1 => onlyCommentsOrWs cs false (depth + 1)

elab tk:"#audit_axioms" : command => do
  let fm ← getFileMap
  match tk.getTailPos? with
  | none => throwError "axiom audit FAILED: missing source position for #audit_axioms"
  | some tailPos =>
    let rest := String.Pos.Raw.extract fm.source ⟨tailPos.byteIdx⟩ fm.source.rawEndPos
    if !onlyCommentsOrWs rest.toList false 0 then
      throwError "axiom audit FAILED: trailing declarations or commands after #audit_axioms"
  let sysLibPrefix? : Option String ← do
    try
      let pInit ← IO.FS.realPath (← Lean.findOLean `Init.Prelude)
      pure <| (pInit.parent.bind (·.parent)).map (fun d =>
        let s := d.toString
        let sep := System.FilePath.pathSeparator.toString
        if s.endsWith sep then s else s ++ sep)
    catch _ =>
      pure none
  let env ← getEnv
  let allowed : List Name := [``propext, ``Classical.choice, ``Quot.sound]
  let mut n : Nat := 0
  let mut bad : Array (Name × Array Name) := #[]
  let mut seen : NameSet := {}
  let mut names : Array Name := #[]
  for h : i in [:env.header.moduleNames.size] do
    let modName := env.header.moduleNames[i]
    let root := modName.getRoot
    let isStdMod ← if root == `Init || root == `Std || root == `Lean then do
      match sysLibPrefix? with
      | none => pure false
      | some pfx =>
        try
          let pMod ← IO.FS.realPath (← Lean.findOLean modName)
          pure (pMod.toString.startsWith pfx)
        catch _ =>
          pure false
    else
      pure false
    if !isStdMod then
      if let some md := env.header.moduleData[i]? then
        for nm in md.constNames do
          if !seen.contains nm then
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

