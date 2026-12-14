//! ksem.py 1~4단계: clean, sentences·clauses, lex_refs(인용·괄호), lex_pred(문형 규칙표).
use crate::karith;
use crate::py::{self, is_space, join_ws, re, strip};
use fancy_regex::Regex;
use std::sync::LazyLock;

// ================================================================ 1. clean
static AMEND: LazyLock<Regex> = LazyLock::new(|| re(concat!(
    r"[<〈＜][ \t]*(?:개[ \t]*정|신[ \t]*설|삭[ \t]*제|전[ \t]*문[ \t]*개[ \t]*정|전[ \t]*부[ \t]*개[ \t]*정|일[ \t]*부[ \t]*개[ \t]*정|타[ \t]*법[ \t]*개[ \t]*정",
    r"|본[ \t]*조[ \t]*신[ \t]*설|제[ \t]*목[ \t]*개[ \t]*정|종[ \t]*전)[^>〉＞<〈＜]*[>〉＞]",
    r"|[<〈＜][^>〉＞<〈＜]*\d{4}\.\s*\d{1,2}\.\s*\d{1,2}\.?\s*삭[ \t]*제[ \t]*[>〉＞]",
    r"|&lt;[ \t]*(?:개[ \t]*정|신[ \t]*설|삭[ \t]*제|전[ \t]*문[ \t]*개[ \t]*정|전[ \t]*부[ \t]*개[ \t]*정|일[ \t]*부[ \t]*개[ \t]*정|타[ \t]*법[ \t]*개[ \t]*정",
    r"|본[ \t]*조[ \t]*신[ \t]*설|제[ \t]*목[ \t]*개[ \t]*정|종[ \t]*전)[^&]*&gt;",
    r"|\([ \t]*(?:\d{4}\.\s*\d{1,2}\.\s*\d{1,2}\.?\s*(?:개[ \t]*정|신[ \t]*설|삭[ \t]*제|전[ \t]*문[ \t]*개[ \t]*정|전[ \t]*부[ \t]*개[ \t]*정|일[ \t]*부[ \t]*개[ \t]*정|본[ \t]*조[ \t]*신[ \t]*설)",
    r"|(?:개[ \t]*정|신[ \t]*설|전[ \t]*문[ \t]*개[ \t]*정|전[ \t]*부[ \t]*개[ \t]*정|일[ \t]*부[ \t]*개[ \t]*정|본[ \t]*조[ \t]*신[ \t]*설)\s+\d{4}\.\s*\d{1,2}\.\s*\d{1,2}\.?)[ \t]*\)")));
static IMG_TAG: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)<img\b[^>]*>(?:\s*</img>)?|</img\s*>"));
static HTML_TAG: LazyLock<Regex> = LazyLock::new(|| re(concat!(
    r"(?i)</?(?:br|p|div|span|table|thead|tbody|tr|td|th|sup|sub|font|b|i|u|a|strong|em|center|hr|col|colgroup|caption",
    r"|li|ul|ol|h[1-6]|blockquote|pre|nobr|small|s|strike|ins|del",
    r"|(?:[ovw]|st1):[A-Za-z]+)\b(?:\s[^<>]*)?/?>")));
static FORMULA_PAREN: LazyLock<Regex> = LazyLock::new(|| re(r"\[수식\]\s+\((?![0-9]{1,3}\)|[가-힣ⅰ-ⅻⅠ-Ⅻ]\))"));
// 파이썬은 `<(style|script)\b[^>]*>.*?</\1\s*>` (re.I | re.S). 역참조가 대소문자를 무시하므로 두 갈래와 같다.
static STYLE_TAG: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?is)<style\b[^>]*>.*?</style\s*>|<script\b[^>]*>.*?</script\s*>"));
pub static FORMULA_ONLY: LazyLock<Regex> = LazyLock::new(|| py::re_full(r"\s*(?:\[수식\]\s*)+[.。,、]?\s*"));
static BRACKET: LazyLock<Regex> = LazyLock::new(|| re(r"\[(?:개정|신설|삭제|본조신설|전문개정|전부개정|일부개정|타법개정|제목개정|종전|시행일|법률|대통령령|헌법불합치|단순위헌|한정위헌)[^\]]*\]"));
static HEAD: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*제\s*\d+\s*조(?:\s*의\s*\d+)?\s*(?:\([^)]*\)\s*|(?=[①-㊿])|$)"));
static HEAD_BARE: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*제\s*\d+\s*조(?:\s*의\s*\d+)?\s+"));
static PARA_NO: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*[①-⑳㉑-㉟㊱-㊿]\s*"));
static ITEM_NO: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*\d+(?:의\d+)?\.\s*"));
static MOK_NO: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*[가-하]\.\s*"));

fn clean_trans(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'ㆍ' => '·',
            '“' | '”' => '"',
            '‘' | '’' => '\'',
            c => c,
        })
        .collect()
}

/// `ksem.clean(s, article)`.
pub fn clean(s: &str, article: bool) -> String {
    if s.is_empty() {
        return String::new();
    }
    let mut s = s.to_string();
    if s.contains('<') {
        s = py::sub(&STYLE_TAG, &s, " ", 0);
        s = py::sub(&IMG_TAG, &s, " [수식] ", 0);
        s = py::sub(&HTML_TAG, &s, " ", 0);
        s = py::sub(&FORMULA_PAREN, &s, "[수식](", 0);
    }
    if s.contains('&') {
        s = s.replace("&quot;", "\"").replace("&nbsp;", " ");
    }
    s = py::sub(&AMEND, &s, "", 0);
    s = py::sub(&BRACKET, &s, "", 0);
    s = py::sub(&HEAD, &s, "", 1);
    if article {
        s = py::sub(&HEAD_BARE, &s, "", 1);
    }
    s = py::sub(&PARA_NO, &s, "", 1);
    s = py::sub(&ITEM_NO, &s, "", 1);
    s = py::sub(&MOK_NO, &s, "", 1);
    join_ws(&clean_trans(&s))
}

// ================================================================ 2. split
static SENT_END: LazyLock<Regex> = LazyLock::new(|| re(r"(?<=[다음함임됨])\.\s+(?=\S)"));

/// `ksem.sentences(text)`.
pub fn sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut last = 0;
    let mut push = |p: &str| {
        let p = strip(p);
        if !p.is_empty() {
            out.push(p.to_string());
        }
    };
    for m in SENT_END.find_iter(text) {
        let m = m.expect("정규식 실행");
        push(&text[last..m.start()]);
        last = m.end();
    }
    push(&text[last..]);
    out
}

pub static PROVISO: LazyLock<Regex> = LazyLock::new(|| re(r"^다만\s*,?\s*"));

static CLAUSE_SPLIT: LazyLock<Regex> =
    LazyLock::new(|| re(r"(하며|되며|있으며|없으며|이며|하고|되고|하되|되되|으나|하나|되나|지만|며)\s*,\s+"));

/// CLAUSE_END_FIX: 연결 어미를 종결형으로. 모두 `…$` 꼴이라 끝 글자 비교로 옮긴다.
/// 마지막 `(\S)며$` → `\1다` 는 '며' 앞에 공백 아닌 글자가 있을 때.
fn clause_end_fix(p: &str) -> String {
    const FIX: [(&str, &str); 28] = [
        ("하며", "한다"), ("되며", "된다"), ("있으며", "있다"), ("없으며", "없다"), ("이며", "이다"), ("하고", "한다"),
        ("되고", "된다"), ("하되", "한다"), ("되되", "된다"), ("있으나", "있다"), ("없으나", "없다"), ("하나", "한다"),
        ("되나", "된다"), ("하지만", "한다"), ("이지만", "이다"), ("되지만", "된다"), ("있지만", "있다"), ("없지만", "없다"),
        ("았지만", "았다"), ("었지만", "었다"), ("였지만", "였다"), ("이었으나", "이었다"), ("였으나", "였다"),
        ("되었으나", "되었다"), ("하였으나", "하였다"), ("했으나", "했다"), ("았으나", "았다"), ("었으나", "었다"),
    ];
    for (suf, rep) in FIX {
        if let Some(head) = p.strip_suffix(suf) {
            return format!("{head}{rep}");
        }
    }
    if let Some(head) = p.strip_suffix('며') {
        if let Some(c) = head.chars().last() {
            if !is_space(c) {
                return format!("{head}다");
            }
        }
    }
    p.to_string()
}

/// `ksem.clauses(sent)`.
pub fn clauses(sent: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut last = 0;
    for c in CLAUSE_SPLIT.captures_iter(sent) {
        let c = c.expect("정규식 실행");
        parts.push(&sent[last..c.get(1).unwrap().end()]);
        last = c.get(0).unwrap().end();
    }
    parts.push(&sent[last..]);
    let np = parts.len();
    let mut out = Vec::with_capacity(np);
    for (i, p) in parts.into_iter().enumerate() {
        let p = strip(p).trim_end_matches('.');
        if i < np - 1 {
            out.push(clause_end_fix(p));
        } else {
            out.push(p.to_string());
        }
    }
    out
}

// ================================================================ 3. lex-ref
static CITE_RX: LazyLock<Regex> = LazyLock::new(|| re(concat!(
    r"(?:「(?P<law>[^」]{1,80})」\s*|(?P<rel>같은\s?법|이\s?법|같은\s?영|같은\s?규칙|이\s?영|이\s?규칙|이\s?조례|법|영|규칙)\s*)?",
    r"(?P<arts>(?:제\d+조(?:의\d+)?(?:\s*제\d+항)?(?:\s*제\d+호(?:의\d+)?)?(?:\s*[가나다라마바사아자차카타파하]목)?(?:\s*(?:본문|단서|각\s?호\s?외의\s?부분|전단|후단))?",
    r"(?:\s*(?:및|또는|·|,|부터|까지|ㆍ)\s*)?)+)",
    r"|(?:제\d+항(?:\s*제\d+호(?:의\d+)?)?(?:\s*[가나다라마바사아자차카타파하]목)?|제\d+호(?:의\d+)?(?:\s*[가나다라마바사아자차카타파하]목)?|(?<![가-힣])[가나다라마바사아자차카타파하]목(?=[에의을를은는부까및또\s·,]|$))",
    r"(?:\s*(?:본문|단서|전단|후단))?(?:\s*(?:및|또는|·|,|부터|까지)\s*(?:제\d+항|제\d+호(?:의\d+)?|[가나다라마바사아자차카타파하]목))*",
    r"|「[^」]{1,80}」")));
static ALIAS_RX: LazyLock<Regex> =
    LazyLock::new(|| re(r#"\(\s*이하\s*(?:이\s*(?:조|항|장|절)에서\s*)?"?([^"()]{1,30})"?\s*(?:이)?라\s*한다\s*\)"#));
static PAREN_RX: LazyLock<Regex> = LazyLock::new(|| re(r"\(([^()]*)\)"));
static EXCL_RX: LazyLock<Regex> = LazyLock::new(|| re(r"(?:은|는|을|를)?\s*제외(?:한다|하며|한)\s*$"));
static INCL_RX: LazyLock<Regex> = LazyLock::new(|| re(r"(?:을|를)?\s*포함(?:한다|하며|한)\s*$"));
static REF_JOSA_RX: LazyLock<Regex> = LazyLock::new(|| re(r"⟧\s+(?=[에의을를은는이가와과로으도만부까])"));

pub struct Lexed {
    pub s: String,
    pub refs: Vec<String>,
    pub aliases: Vec<String>,
    pub excl: Vec<String>,
    pub incl: Vec<String>,
}

/// `ksem.lex_refs(s, arith)`. `arith` 가 Some 이면 산술 괄호를 ⟦Ek⟧ 로 남기고 본문을 쌓는다.
pub fn lex_refs(s: &str, mut arith: Option<&mut Vec<String>>) -> Lexed {
    let mut s = s.to_string();
    let mut aliases = Vec::new();
    if s.contains("이하") && s.contains('(') {
        for c in ALIAS_RX.captures_iter(&s) {
            let c = c.expect("정규식 실행");
            aliases.push(strip(c.get(1).unwrap().as_str()).to_string());
        }
        if !aliases.is_empty() {
            s = py::sub(&ALIAS_RX, &s, "", 0);
        }
    }
    let (mut excl, mut incl) = (Vec::new(), Vec::new());
    if s.contains('(') {
        for _ in 0..3 {
            let s2 = py::sub_fn(&PAREN_RX, &s, 0, |m| {
                let body = strip(m.get(1).unwrap().as_str());
                if py::is_match(&EXCL_RX, body) {
                    excl.push(strip(&py::sub(&EXCL_RX, body, "", 0)).to_string());
                    return String::new();
                }
                if py::is_match(&INCL_RX, body) {
                    incl.push(strip(&py::sub(&INCL_RX, body, "", 0)).to_string());
                    return String::new();
                }
                if let Some(a) = arith.as_deref_mut() {
                    if karith::is_arith(body) {
                        a.push(body.to_string());
                        return format!("⟦E{}⟧", a.len() - 1);
                    }
                }
                String::new()
            });
            if s2 == s {
                break;
            }
            s = s2;
        }
    }
    let mut refs: Vec<String> = Vec::new();
    s = py::sub_m(&CITE_RX, &s, 0, |m| {
        refs.push(strip(m.as_str()).to_string());
        format!(" ⟦R{}⟧", refs.len() - 1)
    });
    if !refs.is_empty() {
        s = py::sub(&REF_JOSA_RX, &s, "⟧", 0);
    }
    Lexed { s: join_ws(&s), refs, aliases, excl, incl }
}

// ================================================================ 4. lex-pred
const DELEG7: &str = r"(?:(?:이|같은)\s+)?(?P<deleg>대통령령|총리령|[가-힣]*부령|부령|[가-힣]*규칙|조례|정관|[가-힣]*고시|[가-힣]*훈령)";
const DELEG4: &str = r"(?:(?:이|같은)\s+)?(?P<deleg>대통령령|총리령|[가-힣]*부령|부령|[가-힣]*규칙|조례|정관)";
const VG: &str = r"(?P<v>\S*?)";

pub struct PredRule {
    pub name: &'static str,
    pub rx: Regex,
    pub mode: &'static str,
}

pub static PRED_RX: LazyLock<Vec<PredRule>> = LazyLock::new(|| {
    let rules: Vec<(&str, String, &str)> = vec![
        ("def", r"(?P<v>)(?:이란|란|이라 함은|라 함은)\s.*(?:을|를)?\s*말한다$".into(), "DEF"),
        ("def2", r"(?P<v>)(?:을|를)?\s*말한다$".into(), "DEF"),
        ("purpose", r"(?P<v>)(?:을|를)?\s*목적으로\s*한다$".into(), "PURPOSE"),
        ("enum", r"(?P<v>)(?:다음\s*각\s*호|다음)(?:와|과)\s*같다$".into(), "ENUM"),
        ("deleg_obl", format!(r"{DELEG7}(?:으로|로)\s*정하여야\s*한다$"), "DELEG_OBL"),
        ("deleg_perm", format!(r"{DELEG7}(?:으로|로)\s*(?:따로\s*)?정할\s*수\s*있다$"), "DELEG_PERM"),
        ("deleg", format!(r"{DELEG7}(?:으로|로)\s*(?:따로\s*)?정한다$"), "DELEG"),
        ("deleg_follow", format!(r"{DELEG4}(?:으로|로)\s*정하는\s*바에\s*따른다$"), "DELEG"),
        ("exempt", r"(?P<v>)그러하지\s*아니하다$".into(), "EXEMPT"),
        ("noapply", r"(?P<v>)(?:을|를|은|는)?\s*적용하지\s*아니한다$".into(), "NOAPPLY"),
        ("apply", r"(?P<v>)(?:을|를)?\s*(?:준용|적용)한다$".into(), "APPLY"),
        ("follow", r"(?P<v>)에\s*따른다$".into(), "FOLLOW"),
        ("deem", r"(?P<v>)(?:으로|로)\s*본다$".into(), "DEEM"),
        ("presume", r"(?P<v>)(?:으로|로)?\s*추정한다$".into(), "PRESUME"),
        ("penalty", r"(?P<v>)에\s*처한다$".into(), "PENALTY"),
        ("penalty2", r"(?P<v>)(?:을|를)\s*(?:병과|감경|면제)(?:한다|할\s*수\s*있다)$".into(), "PENALTY"),
        ("fine", r"(?P<v>)과태료를\s*부과(?:한다|·징수한다)$".into(), "SANCTION"),
        ("proh", format!(r"{VG}(?:여서는|어서는|아서는|해서는|서는)\s*아니\s*된다$"), "PROH"),
        ("proh2", format!(r"{VG}(?:하지|되지|받지|두지|지)\s*못한다$"), "PROH"),
        ("obl_thing", r"(?<=것)(?P<v>이)어야\s*한다$".into(), "OBL"),
        ("obl", format!(r"{VG}(?:여야|어야|아야|해야|야)\s*한다$"), "OBL"),
        ("obl2", format!(r"{VG}(?:여야|어야|아야|해야|야)\s*(?:하는\s*것으로\s*)?본다$"), "OBL"),
        ("noperm", format!(r"{VG}(?:ㄹ|을|할|될|볼|줄|를|를)?\s*수\s*없다$"), "NOPOWER"),
        ("perm", format!(r"{VG}(?:ㄹ|을|할|될|볼|줄)?\s*수\s*있다$"), "PERM"),
        ("establish", r"(?P<v>)(?:을|를)?\s*둔다$".into(), "ESTABLISH"),
        ("establish2", r"(?P<v>)(?:을|를)?\s*둘\s*수\s*있다$".into(), "ESTABLISH"),
        ("effective", r"(?P<v>)\s*시행한다$".into(), "EFFECTIVE"),
        ("expire", r"(?P<v>)효력을\s*(?:잃는다|가진다|상실한다)$".into(), "EFFECT"),
        ("neg", format!(r"{VG}(?:하지|되지|지)\s*아니한다$"), "NEG"),
        ("same", r"(?P<v>)(?:와|과)\s*같다$".into(), "DECL"),
        ("same_also", r"또한\s+(?P<v>같)다$".into(), "DECL"),
        ("decl", format!(r"{VG}(?:한다|된다|진다|있다|없다|이다|본다|둔다|따른다|갖는다|가진다|받는다|잃는다|든다|된다|른다|친다|낸다|다)$"), "DECL"),
        ("order", format!(r"{VG}(?:하라|여라|어라|아라)$"), "OBL"),
        ("proh_nom", format!(r"{VG}(?:여서는|어서는|아서는|해서는|서는)\s*아니\s*됨$"), "PROH"),
        ("proh2_nom", format!(r"{VG}(?:하지|되지|받지|두지|지)\s*못함$"), "PROH"),
        ("obl_nom", format!(r"{VG}(?:여야|어야|아야|해야|야)\s*함$"), "OBL"),
        ("noperm_nom", format!(r"{VG}(?:ㄹ|을|할|될|볼|줄|를)?\s*수\s*없음$"), "NOPOWER"),
        ("perm_nom", format!(r"{VG}(?:ㄹ|을|할|될|볼|줄)?\s*수\s*있음$"), "PERM"),
        ("neg_nom", format!(r"{VG}(?:하지|되지|지)\s*아니함$"), "NEG"),
        ("decl_nom", format!(r"{VG}(?:위법·부당함|위법함|부당함|적법함|타당함|해당함|인정됨|적용함|준용함|제한됨|금지됨|허용됨|취소함|기각함|각하함|인용함|구함)$"), "DECL"),
    ];
    rules.into_iter().map(|(n, rx, m)| PredRule { name: n, rx: re(&format!(r"\s*{rx}")), mode: m }).collect()
});

pub struct Pred {
    pub rule: &'static str,
    pub mode: &'static str,
    pub pre: String,
    pub verb: String,
    pub deleg: Option<String>,
}

/// `_PRED_JOSA_RESTORE_RX.match(c, pos)`: `\s*(을|를|으로|로|에)(?=\s)`.
fn josa_restore(c: &str, pos: usize) -> Option<&str> {
    let t = &c[pos..];
    let t = t.trim_start_matches(is_space);
    for j in ["을", "를", "으로", "로", "에"] {
        if let Some(rest) = t.strip_prefix(j) {
            if rest.chars().next().map_or(false, is_space) {
                return Some(j);
            }
        }
    }
    None
}

/// `ksem.lex_pred(clause)`.
pub fn lex_pred(clause: &str) -> Option<Pred> {
    let c = clause.trim_end_matches([' ', '.']);
    if c.is_empty() || !(c.ends_with('다') || c.ends_with('라') || c.ends_with('함') || c.ends_with('됨') || c.ends_with('음')) {
        return None;
    }
    for r in PRED_RX.iter() {
        let Some(m) = py::search(&r.rx, c) else { continue };
        let st = m.get(0).unwrap().start();
        let mut pre = c[..st].to_string();
        if let Some(j) = josa_restore(c, st) {
            if !pre.is_empty() && !pre.ends_with(' ') {
                pre.push_str(j);
            }
        }
        let v = m.name("v").map_or("", |x| x.as_str());
        let verb = strip(v).to_string();
        let deleg = m.name("deleg").map(|x| x.as_str().to_string());
        if r.name == "def" {
            pre = c[..m.get(0).unwrap().end()].to_string();
        }
        return Some(Pred { rule: r.name, mode: r.mode, pre: strip(&pre).to_string(), verb, deleg });
    }
    None
}
