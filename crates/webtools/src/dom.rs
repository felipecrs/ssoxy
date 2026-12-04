//! Small helpers the extractors share: text, money and counts as sites write them.
use dom_query::{NodeRef, Selection};
use std::collections::BTreeMap;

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

/// How a site writes numbers, from its definition: its prices' currency and decimal separator,
/// and the suffixes it writes counts with.
#[derive(Clone, Copy, Debug, Default)]
pub struct Style<'a> {
    /// The ISO code of the site's prices, such as `ARS`, when the text alone can't say (`$`).
    pub currency: Option<&'a str>,
    /// `,` or `.`: the separator before the decimals. Without it, a lone separator followed by
    /// exactly three digits groups thousands (`1.274`, `1,274`), and any other marks the decimals.
    pub decimal: Option<char>,
    /// Count suffixes and what they multiply by: with `{"mil": 1000}`, `5,9 mil` is 5,900.
    pub units: Option<&'a BTreeMap<String, u64>>,
}

/// An amount of money as a page shows it: `R$ 1.274,15`, `R$200,8`, `US $12.34`, `€ 9,99`.
/// Returns the amount and its ISO currency code: the site's, else the one the text names
/// unambiguously (`$` alone could be any dollar or peso, so it names none).
pub fn money(s: &str, how: Style) -> Option<(f64, Option<String>)> {
    let s = squash(s);
    let named = if s.contains("R$") {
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
    let start = amount(&s, how.currency)?;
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

/// Where the amount in `s` starts: at the number right after the first currency sign or `code`
/// that has one (`R$ 206,99`), or right before it when the text writes the sign after its
/// amounts (`9,99 € statt 12,99 €`), else at the first digit. A product label such as
/// `Air Fryer 3,6L. R$ 206,99` holds other numbers before the price.
fn amount(s: &str, code: Option<&str>) -> Option<usize> {
    let mut signs: Vec<(usize, usize)> = ["R$", "US$", "US $", "€", "£", "$"]
        .into_iter()
        .chain(code)
        .flat_map(|m| s.match_indices(m).map(|(i, m)| (i, m.len())))
        .collect();
    signs.sort_unstable();
    let digit = |c: char| c.is_ascii_digit();
    let after = |(i, len): (usize, usize)| {
        let after = s[i + len..].trim_start();
        after.starts_with(digit).then(|| s.len() - after.len())
    };
    let before = |(i, _): (usize, usize)| {
        let before = s[..i].trim_end();
        let num = |c: char| digit(c) || c == '.' || c == ',';
        before
            .ends_with(digit)
            .then(|| before.trim_end_matches(num).len())
    };
    // Suffix style: some sign follows a number and has none after it.
    let suffix = signs
        .iter()
        .any(|&m| before(m).is_some() && after(m).is_none());
    (signs.into_iter())
        .find_map(|m| if suffix { before(m) } else { after(m) })
        .or_else(|| s.find(digit))
}

/// A count as stores write it: `5.546`, `(123)`, and with the site's `units`, `40K+`, `5,9 mil`
/// or `+10mil vendidos`. The lower bound, as a whole number.
pub fn count(s: &str, how: Style) -> Option<u64> {
    let s = squash(s).to_lowercase();
    let start = s.find(|c: char| c.is_ascii_digit())?;
    let num: String = s[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == ',')
        .collect();
    let rest = s[start + num.len()..].trim_start();
    // The longest suffix that ends a word: `mil` before `mi`, and `mi` not in `minutos`.
    let factor = how
        .units
        .into_iter()
        .flatten()
        .filter(|(unit, _)| {
            let unit = unit.to_lowercase();
            rest.strip_prefix(unit.as_str())
                .is_some_and(|after| !after.starts_with(char::is_alphabetic))
        })
        .max_by_key(|(unit, _)| unit.len())
        .map_or(1, |(_, f)| *f);
    let value: f64 = if factor > 1 {
        num.replace(',', ".").parse().ok()?
    } else {
        num.replace(['.', ','], "").parse().ok()?
    };
    Some((value * factor as f64).round() as u64)
}

/// A rating out of five: `4,8`, `4.5 de 5 estrelas`, `Avaliação: 4,8 de 5`.
pub fn rating(s: &str) -> Option<f64> {
    number(s).filter(|r| (0.0..=5.0).contains(r))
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
        let m = |s| money(s, Style::default());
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
        // The number at the currency, not one in the product's name before it.
        let label =
            "Fritadeira Air Fryer Mondial 3,6L. R$\u{a0}206,99 agora. 6 parcelas de R$\u{a0}38,34.";
        assert_eq!(m(label), brl(206.99));
        assert_eq!(m("Air Fryer 3,5L. R$ 202,39 agora"), brl(202.39));
        let eur = |v: f64| Some((v, Some("EUR".to_owned())));
        assert_eq!(m("Kit 2 un. 9,99 €"), eur(9.99));
        assert_eq!(m("9,99 € 12,99 €"), eur(9.99));
        assert_eq!(m("9,99 € statt 12,99 €"), eur(9.99));
        assert_eq!(m("Kit 2 R$ 9,99"), brl(9.99));
        assert_eq!(m("1,274.50"), Some((1274.5, None)));
        // The site's own currency and separator.
        let ars = Style {
            currency: Some("ARS"),
            decimal: Some(','),
            units: None,
        };
        assert_eq!(money("$ 1.274", ars), Some((1274.0, Some("ARS".into()))));
        assert_eq!(money("$ 1.274,5", ars), Some((1274.5, Some("ARS".into()))));
        assert_eq!(
            money("3 un. ARS 1.500", ars),
            Some((1500.0, Some("ARS".into())))
        );
        let usd = Style {
            currency: Some("USD"),
            decimal: Some('.'),
            units: None,
        };
        assert_eq!(money("1,274.50", usd), Some((1274.5, Some("USD".into()))));
        assert_eq!(money("$ 1.274", Style::default()), Some((1274.0, None)));
    }

    #[test]
    fn reads_counts_as_stores_write_them() {
        let units: BTreeMap<String, u64> = [
            ("k".into(), 1_000),
            ("mil".into(), 1_000),
            ("mi".into(), 1_000_000),
        ]
        .into();
        let how = Style {
            units: Some(&units),
            ..Style::default()
        };
        let count = |s| count(s, how);
        assert_eq!(count("40K+ vendido(s)"), Some(40_000));
        assert_eq!(count("(5,9\u{a0}mil)"), Some(5_900));
        assert_eq!(count("1,2 mi de vendas"), Some(1_200_000));
        assert_eq!(count("5.546 classificações"), Some(5_546));
        assert_eq!(count("+10mil vendidos"), Some(10_000));
        assert_eq!(count("Mais de 50 compras no mês passado"), Some(50));
        assert_eq!(count("3 minutos"), Some(3));
        assert_eq!(count("(123)"), Some(123));
        assert_eq!(count("vendido"), None);
        // Without units, a suffix is only text.
        assert_eq!(super::count("40K+", Style::default()), Some(40));
    }

    #[test]
    fn reads_ratings() {
        assert_eq!(rating("4,7 de 5 estrelas"), Some(4.7));
        assert_eq!(rating("4.8"), Some(4.8));
        assert_eq!(rating("Avaliação: 4,8 de 5"), Some(4.8));
        assert_eq!(rating("12"), None);
    }
}
