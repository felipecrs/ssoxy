//! Small helpers the extractors share: text, money and counts as sites write them.
use dom_query::{NodeRef, Selection};

/// The element's text with runs of whitespace (non-breaking spaces too) collapsed to one space.
pub fn text(node: &NodeRef) -> String {
    squash(&node.text())
}

/// The element's text nodes joined by spaces, so words in separate blocks stay apart:
/// `<div>18 de dez.</div><div>Chega antes</div>` is "18 de dez. Chega antes", not "dez.Chega".
pub fn words(node: &NodeRef) -> String {
    let parts: Vec<String> = node
        .descendants_it()
        .filter(|n| n.is_text())
        .map(|n| n.text().to_string())
        .collect();
    squash(&parts.join(" "))
}

pub fn squash(s: &str) -> String {
    s.split(|c: char| c.is_whitespace() || c == '\u{a0}')
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The text of the first element under `node` that matches `sel` and has any.
pub fn first_text(node: &NodeRef, sel: &str) -> Option<String> {
    let s = Selection::from(*node).try_select(sel)?;
    s.nodes().iter().map(text).find(|t| !t.is_empty())
}

/// The nearest ancestor of `node`, itself included, that matches `sel`.
pub fn closest<'a>(node: &NodeRef<'a>, sel: &str) -> Option<NodeRef<'a>> {
    if node.is(sel) {
        return Some(*node);
    }
    node.ancestors_it(None)
        .find(|a| a.is_element() && a.is(sel))
}

/// How a site writes money: its currency and decimal separator, from its definition.
#[derive(Clone, Copy, Debug, Default)]
pub struct Money<'a> {
    /// The ISO code of the site's prices, such as `ARS`, when the text alone can't say (`$`).
    pub currency: Option<&'a str>,
    /// `,` or `.`: the separator before the decimals. Without it, a lone separator followed by
    /// exactly three digits groups thousands (`1.274`, `1,274`), and any other marks the decimals.
    pub decimal: Option<char>,
}

/// An amount of money as a page shows it: `R$ 1.274,15`, `R$200,8`, `US $12.34`, `€ 9,99`.
/// Returns the amount and its ISO currency code: the site's, else the one the text names
/// unambiguously (`$` alone could be any dollar or peso, so it names none).
pub fn money(s: &str, how: Money) -> Option<(f64, Option<String>)> {
    let s = squash(s);
    let named = if s.contains("R$") || s.contains(" reais") {
        Some("BRL")
    } else if s.contains("US$") || s.contains("US $") {
        Some("USD")
    } else if s.contains('€') {
        Some("EUR")
    } else if s.contains('£') {
        Some("GBP")
    } else {
        None
    };
    let currency = how.currency.or(named).map(str::to_owned);
    if currency.as_deref() == Some("BRL")
        && let Some(v) = spoken_reais(&s)
    {
        return Some((v, currency));
    }
    // The first run of digits and separators after the symbol.
    let start = s.find(|c: char| c.is_ascii_digit())?;
    let num: String = s[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == ',')
        .collect();
    let num = num.trim_end_matches(['.', ',']);
    let decimal = how.decimal.or_else(|| {
        let last = num.rfind(['.', ','])?;
        let sep = num[last..].chars().next()?;
        let lone = num.matches(['.', ',']).count() == 1;
        // `1.274` and `1,274` group thousands; `12.34`, `200,8` and `1.274,15` end in decimals.
        (!(lone && num.len() - last - 1 == 3)).then_some(sep)
    });
    let plain: String = num
        .chars()
        .filter_map(|c| match c {
            '0'..='9' => Some(c),
            c if Some(c) == decimal => Some('.'),
            _ => None,
        })
        .collect();
    plain.parse().ok().map(|v| (v, currency))
}

/// An amount as a Brazilian screen reader says it: "419 reais com 90 centavos", "Antes: 1.249
/// reais".
fn spoken_reais(s: &str) -> Option<f64> {
    let (before, after) = s.split_once(" reais")?;
    let whole: f64 = before.rsplit(' ').next()?.replace('.', "").parse().ok()?;
    let cents = after
        .split_once(" centavo")
        .and_then(|(c, _)| c.rsplit(' ').next()?.parse::<f64>().ok())
        .unwrap_or_default();
    Some(whole + cents / 100.0)
}

/// A count as stores write it: `40K+`, `5,9 mil`, `5.546`, `(1.2k)`, `+10mil vendidos`. The
/// lower bound, as a whole number.
pub fn count(s: &str) -> Option<u64> {
    let s = squash(s).to_lowercase();
    let start = s.find(|c: char| c.is_ascii_digit())?;
    let num: String = s[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == ',')
        .collect();
    let rest = s[start + num.len()..].trim_start();
    let factor = if rest.starts_with("mil") || rest.starts_with('k') {
        1_000.0
    } else if rest.starts_with("mi") || rest.starts_with('m') {
        1_000_000.0
    } else {
        1.0
    };
    let value: f64 = if factor > 1.0 {
        num.replace(',', ".").parse().ok()?
    } else {
        num.replace(['.', ','], "").parse().ok()?
    };
    Some((value * factor).round() as u64)
}

/// A rating out of five: `4,8`, `4.5 de 5 estrelas`, `Avaliação: 4,8 de 5`.
pub fn rating(s: &str) -> Option<f32> {
    number(s)
        .map(|r| r as f32)
        .filter(|r| (0.0..=5.0).contains(r))
}

/// The first decimal number in `s`, with a comma or a dot before the decimals: `2% de Cashback`
/// is 2, `1,5%` is 1.5, `0,50 pt(s)` is 0.5.
pub fn number(s: &str) -> Option<f64> {
    let start = s.find(|c: char| c.is_ascii_digit())?;
    let num: String = s[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == ',')
        .collect();
    num.trim_end_matches(['.', ','])
        .replace(',', ".")
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_money_as_stores_write_it() {
        let m = |s| money(s, Money::default());
        let brl = |v: f64| Some((v, Some("BRL".to_owned())));
        assert_eq!(m("R$ 1.274,15"), brl(1274.15));
        assert_eq!(m("R$200,8"), brl(200.8));
        assert_eq!(m("R$\u{a0}273,60 agora"), brl(273.6));
        assert_eq!(m("R$ 1.274"), brl(1274.0));
        assert_eq!(m("R$ 305"), brl(305.0));
        assert_eq!(m("US $1,274.15"), Some((1274.15, Some("USD".into()))));
        assert_eq!(m("$12.34"), Some((12.34, None)));
        assert_eq!(m("€ 9,99"), Some((9.99, Some("EUR".into()))));
        assert_eq!(m("grátis"), None);
        assert_eq!(m("419 reais com 90 centavos"), brl(419.9));
        assert_eq!(m("Antes: 1.249 reais"), brl(1249.0));
        assert_eq!(m("1,274.50"), Some((1274.5, None)));
        // The site's own currency and separator.
        let ars = Money {
            currency: Some("ARS"),
            decimal: Some(','),
        };
        assert_eq!(money("$ 1.274", ars), Some((1274.0, Some("ARS".into()))));
        assert_eq!(money("$ 1.274,5", ars), Some((1274.5, Some("ARS".into()))));
        let usd = Money {
            currency: Some("USD"),
            decimal: Some('.'),
        };
        assert_eq!(money("1,274.50", usd), Some((1274.5, Some("USD".into()))));
        assert_eq!(money("$ 1.274", Money::default()), Some((1274.0, None)));
    }

    #[test]
    fn reads_counts_as_stores_write_them() {
        assert_eq!(count("40K+ vendido(s)"), Some(40_000));
        assert_eq!(count("(5,9\u{a0}mil)"), Some(5_900));
        assert_eq!(count("5.546 classificações"), Some(5_546));
        assert_eq!(count("+10mil vendidos"), Some(10_000));
        assert_eq!(count("Mais de 50 compras no mês passado"), Some(50));
        assert_eq!(count("(123)"), Some(123));
        assert_eq!(count("vendido"), None);
    }

    #[test]
    fn reads_ratings() {
        assert_eq!(rating("4,7 de 5 estrelas"), Some(4.7));
        assert_eq!(rating("4.8"), Some(4.8));
        assert_eq!(rating("Avaliação: 4,8 de 5"), Some(4.8));
        assert_eq!(rating("12"), None);
    }
}
