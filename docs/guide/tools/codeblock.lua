-- PDF 조판용 pandoc Lua 필터 (docs/guide, scripts/guide_build.py 가 쓴다)
-- 1. 코드 블록: 긴 줄을 화면 폭 기준으로 접고, 한글은 한글 고정폭 글꼴로, 고정폭 글꼴에 없는 기호는 기호 글꼴로 감싼다
-- 2. 인라인 코드: 같은 글꼴 처리 + 긴 식별자 줄바꿈 허용
-- 3. 본문 글자: 주 글꼴에 없는 기호(⟨⟩⟦⟧⊢∉►)만 기호 글꼴로
-- 기본 TeX 배포판에 있는 fancyvrb 만 쓴다 (fvextra 없이).

local WRAP = 92 -- 코드 블록 한 줄의 최대 칸 수 (한글 = 2칸)

-- 본문 주 글꼴(맑은 고딕 등)에 없는 기호
local TEXT_SYM = { [0x27E8]=true, [0x27E9]=true, [0x27E6]=true, [0x27E7]=true, [0x22A2]=true, [0x2209]=true, [0x25BA]=true,
                   [0x2212]=true, [0x2218]=true, [0x27FA]=true }
-- 코드 고정폭 글꼴(Consolas 등)에 없는 수학 기호
local MONO_SYM = { [0x27E8]=true, [0x27E9]=true, [0x27E6]=true, [0x27E7]=true, [0x22A2]=true, [0x2209]=true,
                   [0x2200]=true, [0x2203]=true, [0x2227]=true, [0x2228]=true, [0x2208]=true, [0x2286]=true,
                   [0x21D2]=true, [0x2192]=false }

local function is_han(cp)
  return (cp >= 0xAC00 and cp <= 0xD7A3) or (cp >= 0x3130 and cp <= 0x318F) or (cp >= 0x1100 and cp <= 0x11FF)
      or (cp >= 0x3000 and cp <= 0x303F) or (cp >= 0x2460 and cp <= 0x24FF) or (cp >= 0x4E00 and cp <= 0x9FFF)
      or (cp >= 0xFF00 and cp <= 0xFFEF)
end

local function width(cp)
  if is_han(cp) then return 2 end
  return 1
end

local function esc_char(cp)
  if cp == 92 then return "\\gbs{}" end
  if cp == 123 then return "\\glb{}" end
  if cp == 125 then return "\\grb{}" end
  return utf8.char(cp)
end

-- 고정폭 문맥(코드)의 글자 열을 글꼴별 묶음으로 바꾼다. commandchars=\\\{\} 아래에서 쓴다.
local function mono_runs(s)
  local out, cur, cls = {}, {}, nil
  local function flush()
    if #cur > 0 then
      local t = table.concat(cur)
      if cls == "han" then t = "\\gmhan{" .. t .. "}" elseif cls == "sym" then t = "\\gmsym{" .. t .. "}" end
      out[#out + 1] = t
    end
    cur = {}
  end
  for _, cp in utf8.codes(s) do
    local c = "plain"
    if is_han(cp) then c = "han" elseif MONO_SYM[cp] then c = "sym" end
    if c ~= cls then flush(); cls = c end
    cur[#cur + 1] = esc_char(cp)
  end
  flush()
  return table.concat(out)
end

local function wrap_line(line)
  local parts, cur, w = {}, {}, 0
  for _, cp in utf8.codes(line) do
    local cw = width(cp)
    if w + cw > WRAP then
      parts[#parts + 1] = utf8.char(table.unpack(cur))
      cur, w = { 32, 32, 32, 32 }, 4
    end
    cur[#cur + 1] = cp
    w = w + cw
  end
  parts[#parts + 1] = utf8.char(table.unpack(cur))
  return parts
end

function CodeBlock(el)
  if not FORMAT:match("latex") then return nil end
  local lines = {}
  for line in (el.text .. "\n"):gmatch("(.-)\r?\n") do
    line = line:gsub("\t", "    ")
    if line == "" then
      lines[#lines + 1] = ""
    else
      for _, p in ipairs(wrap_line(line)) do lines[#lines + 1] = mono_runs(p) end
    end
  end
  return pandoc.RawBlock("latex",
    "\\begin{Verbatim}[commandchars=\\\\\\{\\},fontsize=\\small,frame=leftline,framerule=0.6pt,rulecolor=\\color{guiderule},xleftmargin=4pt,framesep=6pt]\n"
    .. table.concat(lines, "\n") .. "\n\\end{Verbatim}")
end

local function tex_escape(cp)
  local map = { [92]="\\textbackslash{}", [123]="\\{", [125]="\\}", [36]="\\$", [38]="\\&", [35]="\\#",
                [94]="\\textasciicircum{}", [95]="\\_", [37]="\\%", [126]="\\textasciitilde{}" }
  return map[cp] or utf8.char(cp)
end

function Code(el)
  if not FORMAT:match("latex") then return nil end
  local out, cur, cls = {}, {}, nil
  local function flush()
    if #cur > 0 then
      local t = table.concat(cur)
      if cls == "han" then t = "{\\guidehanmono " .. t .. "}" elseif cls == "sym" then t = "{\\guidesymmono " .. t .. "}" end
      out[#out + 1] = t
    end
    cur = {}
  end
  local long = utf8.len(el.text) and utf8.len(el.text) > 24
  for _, cp in utf8.codes(el.text) do
    local c = "plain"
    if is_han(cp) then c = "han" elseif MONO_SYM[cp] then c = "sym" end
    if c ~= cls then flush(); cls = c end
    local t = tex_escape(cp)
    if long and (cp == 47 or cp == 46 or cp == 95 or cp == 44) then t = t .. "\\allowbreak{}" end
    cur[#cur + 1] = t
  end
  flush()
  return pandoc.RawInline("latex", "\\texttt{" .. table.concat(out) .. "}")
end

function Str(el)
  if not FORMAT:match("latex") then return nil end
  local has = false
  for _, cp in utf8.codes(el.text) do
    if TEXT_SYM[cp] then has = true; break end
  end
  if not has then return nil end
  local res, buf = {}, {}
  local function flush()
    if #buf > 0 then res[#res + 1] = pandoc.Str(table.concat(buf)); buf = {} end
  end
  for _, cp in utf8.codes(el.text) do
    if TEXT_SYM[cp] then
      flush()
      res[#res + 1] = pandoc.RawInline("latex", "\\gsym{" .. utf8.char(cp) .. "}")
    else
      buf[#buf + 1] = utf8.char(cp)
    end
  end
  flush()
  return res
end
