//! Office Math (OMML) to LaTeX, for Word equations. Covers fractions, scripts, radicals, n-ary
//! operators (sums, integrals, products), delimiters, functions, accents, bars, matrices,
//! equation arrays, limits and Greek/operator symbols; unknown elements keep their content.

use super::Elem;

pub(super) fn omml_to_latex(el: &Elem) -> String {
    let latex = kids(el, 0);
    latex.split_whitespace().collect::<Vec<_>>().join(" ")
}

const MAX_DEPTH: usize = 60;

fn kids(el: &Elem, depth: usize) -> String {
    let mut out = String::new();
    for c in el.children() {
        out.push_str(&node(c, depth + 1));
    }
    out
}

fn part(el: &Elem, name: &str, depth: usize) -> String {
    el.child(name).map(|c| kids(c, depth)).unwrap_or_default()
}

fn prop<'a>(el: &'a Elem, pr: &str, name: &str) -> Option<&'a str> {
    el.child(pr)?.child(name)?.attr("val")
}

fn group(s: String) -> String {
    format!("{{{s}}}")
}

const KNOWN_FUNCTIONS: &[&str] = &[
    "sin", "cos", "tan", "cot", "sec", "csc", "arcsin", "arccos", "arctan", "sinh", "cosh", "tanh",
    "coth", "log", "ln", "lg", "exp", "lim", "liminf", "limsup", "max", "min", "sup", "inf", "det",
    "dim", "ker", "gcd", "deg", "arg", "Pr", "hom",
];

fn node(el: &Elem, depth: usize) -> String {
    if depth > MAX_DEPTH {
        return String::new();
    }
    match el.name.as_str() {
        "r" => run(el),
        "f" => {
            let (n, d) = (part(el, "num", depth), part(el, "den", depth));
            match prop(el, "fPr", "type") {
                Some("noBar") => format!("\\binom{}{}", group(n), group(d)),
                Some("lin" | "skw") => format!("{n}/{d}"),
                _ => format!("\\frac{}{}", group(n), group(d)),
            }
        }
        "sSup" => format!("{}^{}", base(el, depth), group(part(el, "sup", depth))),
        "sSub" => format!("{}_{}", base(el, depth), group(part(el, "sub", depth))),
        "sSubSup" => format!(
            "{}_{}^{}",
            base(el, depth),
            group(part(el, "sub", depth)),
            group(part(el, "sup", depth))
        ),
        "sPre" => format!(
            "{{}}_{}^{}{}",
            group(part(el, "sub", depth)),
            group(part(el, "sup", depth)),
            group(part(el, "e", depth))
        ),
        "rad" => {
            let deg = part(el, "deg", depth);
            let e = part(el, "e", depth);
            if deg.trim().is_empty() || prop(el, "radPr", "degHide") == Some("1") {
                format!("\\sqrt{}", group(e))
            } else {
                format!("\\sqrt[{}]{}", deg.trim(), group(e))
            }
        }
        "nary" => {
            let op = match prop(el, "naryPr", "chr") {
                Some(c) => symbol(c.chars().next().unwrap_or('∫')),
                None => "\\int ".to_string(),
            };
            let (sub, sup) = (part(el, "sub", depth), part(el, "sup", depth));
            let mut out = op;
            if !sub.trim().is_empty() {
                out.push_str(&format!("_{}", group(sub)));
            }
            if !sup.trim().is_empty() {
                out.push_str(&format!("^{}", group(sup)));
            }
            out.push(' ');
            out.push_str(&group(part(el, "e", depth)));
            out
        }
        "d" => delimiters(el, depth),
        "func" => {
            let name = el
                .child("fName")
                .map(|n| n.text().trim().to_string())
                .unwrap_or_default();
            let head = if KNOWN_FUNCTIONS.contains(&name.as_str()) {
                format!("\\{name} ")
            } else if name.is_empty() {
                String::new()
            } else {
                format!("\\operatorname{{{name}}} ")
            };
            format!("{head}{}", group(part(el, "e", depth)))
        }
        "acc" => {
            let cmd = match prop(el, "accPr", "chr").and_then(|c| c.chars().next()) {
                Some('\u{303}') => "\\tilde",
                Some('\u{304}') => "\\bar",
                Some('\u{307}') => "\\dot",
                Some('\u{308}') => "\\ddot",
                Some('\u{20D7}') => "\\vec",
                Some('\u{30C}') => "\\check",
                Some('\u{306}') => "\\breve",
                _ => "\\hat",
            };
            format!("{cmd}{}", group(part(el, "e", depth)))
        }
        "bar" => {
            let cmd = if prop(el, "barPr", "pos") == Some("bot") {
                "\\underline"
            } else {
                "\\overline"
            };
            format!("{cmd}{}", group(part(el, "e", depth)))
        }
        "groupChr" => {
            let under = prop(el, "groupChrPr", "chr") == Some("\u{23DF}")
                || prop(el, "groupChrPr", "pos") == Some("bot");
            let cmd = if under { "\\underbrace" } else { "\\overbrace" };
            format!("{cmd}{}", group(part(el, "e", depth)))
        }
        "limLow" | "limUpp" => {
            let (e, lim) = (part(el, "e", depth), part(el, "lim", depth));
            let lower = el.name == "limLow";
            let trimmed = e.trim();
            let is_op = trimmed.starts_with('\\') && !trimmed.contains('{');
            match (lower, is_op) {
                (true, true) => format!("{trimmed}_{}", group(lim)),
                (true, false) => format!("\\underset{}{}", group(lim), group(e)),
                (false, _) => format!("\\overset{}{}", group(lim), group(e)),
            }
        }
        "m" => {
            let rows: Vec<String> = el
                .children()
                .filter(|r| r.name == "mr")
                .map(|r| {
                    r.children()
                        .filter(|c| c.name == "e")
                        .map(|c| kids(c, depth))
                        .collect::<Vec<_>>()
                        .join(" & ")
                })
                .collect();
            format!("\\begin{{matrix}}{}\\end{{matrix}}", rows.join(" \\\\ "))
        }
        "eqArr" => {
            let rows: Vec<String> = el
                .children()
                .filter(|c| c.name == "e")
                .map(|c| kids(c, depth))
                .collect();
            format!("\\begin{{aligned}}{}\\end{{aligned}}", rows.join(" \\\\ "))
        }
        "box" | "borderBox" | "phant" => part(el, "e", depth),
        n if n.ends_with("Pr") => String::new(),
        _ => kids(el, depth),
    }
}

fn base(el: &Elem, depth: usize) -> String {
    let e = part(el, "e", depth);
    // `x_1^2` style: wrap multi-token bases so the script attaches to the whole base.
    if e.chars().count() > 1 && !e.starts_with('\\') && !e.starts_with('{') {
        group(e)
    } else {
        e
    }
}

fn delimiters(el: &Elem, depth: usize) -> String {
    let open = prop(el, "dPr", "begChr").unwrap_or("(");
    let close = prop(el, "dPr", "endChr").unwrap_or(")");
    let sep = prop(el, "dPr", "sepChr").unwrap_or("|");
    let items: Vec<String> = el
        .children()
        .filter(|c| c.name == "e")
        .map(|c| kids(c, depth))
        .collect();
    format!(
        "\\left{} {} \\right{}",
        delimiter(open),
        items.join(&format!(" {} ", delimiter_inner(sep))),
        delimiter(close)
    )
}

fn delimiter(c: &str) -> String {
    match c {
        "" => ".".into(),
        "{" => "\\{".into(),
        "}" => "\\}".into(),
        "\u{2016}" => "\\|".into(),
        "\u{230A}" => "\\lfloor".into(),
        "\u{230B}" => "\\rfloor".into(),
        "\u{2308}" => "\\lceil".into(),
        "\u{2309}" => "\\rceil".into(),
        "\u{27E8}" | "\u{2329}" | "\u{3008}" => "\\langle".into(),
        "\u{27E9}" | "\u{232A}" | "\u{3009}" => "\\rangle".into(),
        other => other.to_string(),
    }
}

fn delimiter_inner(c: &str) -> String {
    match c {
        "" => String::new(),
        "\u{2223}" => "\\mid".into(),
        other => delimiter(other),
    }
}

fn run(r: &Elem) -> String {
    let text: String = r
        .children()
        .filter(|c| c.name == "t")
        .map(Elem::text)
        .collect();
    let rpr = r.child("rPr");
    let literal = rpr.and_then(|p| p.child("nor")).is_some();
    let plain = rpr.and_then(|p| p.child("sty")).and_then(|s| s.attr("val")) == Some("p");
    if literal {
        return format!("\\text{{{}}}", text.trim());
    }
    if plain && text.chars().count() > 1 && text.chars().all(char::is_alphabetic) {
        return format!("\\mathrm{{{text}}}");
    }
    text.chars().map(symbol).collect()
}

/// LaTeX for one math character: Greek, operators, relations, arrows, escapes.
fn symbol(c: char) -> String {
    let s = match c {
        'α' => "\\alpha ",
        'β' => "\\beta ",
        'γ' => "\\gamma ",
        'δ' => "\\delta ",
        'ε' | 'ϵ' => "\\epsilon ",
        'ζ' => "\\zeta ",
        'η' => "\\eta ",
        'θ' => "\\theta ",
        'ϑ' => "\\vartheta ",
        'ι' => "\\iota ",
        'κ' => "\\kappa ",
        'λ' => "\\lambda ",
        'μ' => "\\mu ",
        'ν' => "\\nu ",
        'ξ' => "\\xi ",
        'π' => "\\pi ",
        'ρ' => "\\rho ",
        'σ' => "\\sigma ",
        'ς' => "\\varsigma ",
        'τ' => "\\tau ",
        'υ' => "\\upsilon ",
        'φ' => "\\phi ",
        'ϕ' => "\\varphi ",
        'χ' => "\\chi ",
        'ψ' => "\\psi ",
        'ω' => "\\omega ",
        'Γ' => "\\Gamma ",
        'Δ' => "\\Delta ",
        'Θ' => "\\Theta ",
        'Λ' => "\\Lambda ",
        'Ξ' => "\\Xi ",
        'Π' => "\\Pi ",
        'Σ' => "\\Sigma ",
        'Φ' => "\\Phi ",
        'Ψ' => "\\Psi ",
        'Ω' => "\\Omega ",
        '∑' => "\\sum ",
        '∏' => "\\prod ",
        '∐' => "\\coprod ",
        '∫' => "\\int ",
        '∬' => "\\iint ",
        '∭' => "\\iiint ",
        '∮' => "\\oint ",
        '⋃' => "\\bigcup ",
        '⋂' => "\\bigcap ",
        '±' => "\\pm ",
        '∓' => "\\mp ",
        '×' => "\\times ",
        '÷' => "\\div ",
        '·' | '⋅' => "\\cdot ",
        '∘' => "\\circ ",
        '∗' => "* ",
        '−' => "-",
        '≤' | '⩽' => "\\leq ",
        '≥' | '⩾' => "\\geq ",
        '≠' => "\\neq ",
        '≈' => "\\approx ",
        '≡' => "\\equiv ",
        '∼' => "\\sim ",
        '≃' => "\\simeq ",
        '≅' => "\\cong ",
        '∝' => "\\propto ",
        '≪' => "\\ll ",
        '≫' => "\\gg ",
        '∞' => "\\infty ",
        '∂' => "\\partial ",
        '∇' => "\\nabla ",
        '∈' => "\\in ",
        '∉' => "\\notin ",
        '∋' => "\\ni ",
        '⊂' => "\\subset ",
        '⊃' => "\\supset ",
        '⊆' => "\\subseteq ",
        '⊇' => "\\supseteq ",
        '∪' => "\\cup ",
        '∩' => "\\cap ",
        '∅' => "\\emptyset ",
        '∀' => "\\forall ",
        '∃' => "\\exists ",
        '¬' => "\\neg ",
        '∧' => "\\wedge ",
        '∨' => "\\vee ",
        '⊕' => "\\oplus ",
        '⊗' => "\\otimes ",
        '→' => "\\to ",
        '←' => "\\leftarrow ",
        '↔' => "\\leftrightarrow ",
        '⇒' => "\\Rightarrow ",
        '⇐' => "\\Leftarrow ",
        '⇔' => "\\Leftrightarrow ",
        '↦' => "\\mapsto ",
        '…' | '⋯' => "\\ldots ",
        '⋮' => "\\vdots ",
        '⋱' => "\\ddots ",
        '′' => "'",
        '″' => "''",
        '°' => "^\\circ ",
        'ℝ' => "\\mathbb{R} ",
        'ℕ' => "\\mathbb{N} ",
        'ℤ' => "\\mathbb{Z} ",
        'ℚ' => "\\mathbb{Q} ",
        'ℂ' => "\\mathbb{C} ",
        'ℏ' => "\\hbar ",
        'ℓ' => "\\ell ",
        '√' => "\\sqrt{}",
        '∠' => "\\angle ",
        '⊥' => "\\perp ",
        '∥' => "\\parallel ",
        '#' => "\\# ",
        '$' => "\\$ ",
        '%' => "\\% ",
        '&' => "\\& ",
        '_' => "\\_ ",
        '{' => "\\{ ",
        '}' => "\\} ",
        '~' => "\\sim ",
        '\\' => "\\backslash ",
        '^' => "\\^{} ",
        '\u{a0}' | '\u{2061}' | '\u{2062}' | '\u{2063}' => " ",
        _ => return c.to_string(),
    };
    s.to_string()
}
