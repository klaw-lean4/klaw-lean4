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

/-- 라이브러리 디렉터리의 실제 경로 접두사. 없으면 `none`. -/
private def realLibPrefix (lib : System.FilePath) : IO (Option String) := do
  try
    let p ← IO.FS.realPath lib
    let s := p.toString
    let sep := System.FilePath.pathSeparator.toString
    pure <| some (if s.endsWith sep then s else s ++ sep)
  catch _ =>
    pure none

elab tk:"#audit_axioms" : command => do
  let fm ← getFileMap
  match tk.getPos?, tk.getTailPos? with
  | some pos, some tailPos =>
    -- 다른 모듈의 매크로가 인용으로 복사한 토큰은 위치가 그 정의 파일 기준이다. 이 파일의 같은 자리에
    -- `#audit_axioms` 글자가 없으면 매크로 경유 호출로 보고 거부한다 (#607).
    if tailPos.byteIdx > fm.source.rawEndPos.byteIdx || pos.byteIdx > tailPos.byteIdx ||
        String.Pos.Raw.extract fm.source ⟨pos.byteIdx⟩ ⟨tailPos.byteIdx⟩ != "#audit_axioms" then
      throwError "axiom audit FAILED: #audit_axioms 는 현재 파일에 직접 써야 한다 (매크로 경유 호출 거부)"
    let rest := String.Pos.Raw.extract fm.source ⟨tailPos.byteIdx⟩ fm.source.rawEndPos
    if !onlyCommentsOrWs rest.toList false 0 then
      throwError "axiom audit FAILED: trailing declarations or commands after #audit_axioms"
  | _, _ => throwError "axiom audit FAILED: missing source position for #audit_axioms"
  -- 기준 경로는 툴체인의 라이브러리 디렉터리다. `findOLean` 탐색 결과로 만들면 프로젝트에
  -- `Init/Prelude.lean` 같은 그림자 모듈을 두어 접두사를 프로젝트 빌드 디렉터리로 바꿀 수 있고,
  -- 그러면 프로젝트 모듈이 감사에서 빠진다 (#607).
  let sysLibPrefix? : Option String ← do
    -- 지금 실행 중인 컴파일러(`IO.appPath`, 심볼릭 링크 해소 후 `.../bin/lean`) 위치에서
    -- 툴체인 라이브러리를 먼저 복원한다. 서브프로세스 호출이 없어 `PATH`·`LEAN_SYSROOT`
    -- 환경에 흔들리지 않고, 그림자 모듈로 접두사를 바꿀 수 없어 위 주석의 보호가 유지된다.
    let fromApp : IO (Option String) := do
      try
        let app ← IO.FS.realPath (← IO.appPath)
        match app.parent with
        | some binDir =>
          match binDir.parent with
          | some root => realLibPrefix (root / "lib" / "lean")
          | none => pure none
        | none => pure none
      catch _ =>
        pure none
    match ← fromApp with
    | some pfx => pure (some pfx)
    | none =>
      -- 실행 파일이 프록시(elan 등)라 라이브러리를 못 찾으면 `findSysroot` 로 폴백한다.
      -- `findSysroot` 는 `PATH` 의 `lean` 서브프로세스를 실행할 수 있어 예외까지 감싼다.
      try
        realLibPrefix (← getLibDir (← findSysroot))
      catch _ =>
        pure none
  -- 접두사를 못 찾으면 표준 모듈을 프로젝트 모듈로 오인해 감사 전체가 거짓 실패한다.
  -- 조용히 진행하지 않고 원인을 밝혀 실패한다.
  let some sysLibPrefix := sysLibPrefix?
    | throwError "axiom audit FAILED: cannot locate toolchain library directory"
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
      try
        let pMod ← IO.FS.realPath (← Lean.findOLean modName)
        pure (pMod.toString.startsWith sysLibPrefix)
      catch _ =>
        pure false
    else
      pure false
    if !isStdMod then
      match env.header.moduleData[i]? with
      | some md =>
        for nm in md.constNames do
          if !seen.contains nm then
            seen := seen.insert nm
            names := names.push nm
      | none =>
        throwError m!"axiom audit FAILED: missing moduleData for {modName}"
  names := env.constants.foldStage2 (fun acc nm _ =>
    if !seen.contains nm then acc.push nm else acc) names
  for name in names do
    if !isCompilerAux env name then
      n := n + 1
    let axs ← collectAxioms name
    let extra := axs.filter (fun a => !allowed.contains a)
    if !extra.isEmpty then bad := bad.push (name, extra)
  if bad.isEmpty then
    logInfo m!"axiom audit ok: {n} declarations ({names.size} checked incl. compiler aux)"
  else
    throwError m!"axiom audit FAILED: {bad.toList}"

