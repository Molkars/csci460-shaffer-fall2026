use std::rc::Rc;

use chisel::types::*;
use chisel::{
    Location, Source, Spanned, TokenData, TokenType, TokenValue, TokenizeError, Tokenizer,
};

fn src(s: &str) -> Rc<Source> {
    Source::new("test", s)
}

fn notch() -> Tokenizer {
    Tokenizer::new()
        .with_token_type("_ws", WHITESPACE)
        .with_token_type("string", STR)
        .with_token_type("bool", BOOL)
        .with_token_type("ident", IDENT)
        .with_token_type("decimal", DECIMAL)
        .with_token_type("int", INT)
        .with_token_type("_comment", POUND_COMMENT)
        .with_token_type("_comment", C_COMMENT)
        .with_pairs(LiteralTokenType::common())
}

/// (kind, value string, start index, end index)
fn all(t: &Tokenizer, s: &str) -> Vec<(String, String, usize, usize)> {
    let stream = t.tokenize_source(src(s), &[]).expect("tokenize");
    stream
        .tokens()
        .iter()
        .map(|k| {
            (
                k.kind.to_string(),
                k.str(),
                k.span.start.index,
                k.span.end.index,
            )
        })
        .collect()
}

fn err(t: &mut Tokenizer) -> TokenizeError {
    t.next_token().expect_err("expected error")
}

fn first_note(e: &TokenizeError) -> String {
    e.diagnostic.notes()[0].clone()
}

#[test]
fn basic_tokenization() {
    let mut t = Tokenizer::new()
        .with_token_type("ident", IDENT)
        .with_token_type("_ws", WHITESPACE)
        .with_token_type("int", INT)
        .create(src("hello world 123"));
    let mut got = vec![];
    while let Some(k) = t.next_token().unwrap() {
        got.push((
            k.kind.to_string(),
            k.str(),
            k.span.start.index,
            k.span.end.index,
        ));
    }
    let e = |a: &str, b: &str, c, d| (a.to_string(), b.to_string(), c, d);
    assert_eq!(
        got,
        vec![
            e("ident", "hello", 0, 5),
            e("_ws", " ", 5, 6),
            e("ident", "world", 6, 11),
            e("_ws", " ", 11, 12),
            e("int", "123", 12, 15),
        ]
    );
}

#[test]
fn peek_token_is_cached() {
    let mut t = Tokenizer::new()
        .with_token_type("ident", IDENT)
        .create(src("test"));
    let p1 = t.peek_token().unwrap().unwrap();
    let p2 = t.peek_token().unwrap().unwrap();
    assert_eq!(p1, p2);
    assert_eq!(t.location(), Location::default());
    let c = t.next_token().unwrap().unwrap();
    assert_eq!(p1, c);
    assert_eq!(t.location(), Location::new(4, 1, 5));
    assert!(t.peek_token().unwrap().is_none());
}

#[test]
fn strings() {
    let r = all(&notch(), "\"hello world\" 'single'");
    assert_eq!(r[0], ("string".into(), "hello world".into(), 0, 13));
    assert_eq!(r[1].0, "_ws");
    assert_eq!(r[2], ("string".into(), "single".into(), 14, 22));
}

#[test]
fn string_escapes() {
    let r = all(&notch(), r#""hello\nworld\t\"test\"" 'it\'s' "a\\b\r""#);
    assert_eq!(
        r[0],
        ("string".into(), "hello\nworld\t\"test\"".into(), 0, 24)
    );
    assert_eq!(r[2].1, "it's");
    assert_eq!(r[4].1, "a\\b\r");
}

#[test]
fn unterminated_string() {
    let mut t = notch().create(src("\"unterminated"));
    let e = err(&mut t);
    assert_eq!(
        first_note(&e),
        "unterminated string, expected the quote character \""
    );
    let mut t = notch().create(src("'abc\ndef'"));
    assert!(first_note(&err(&mut t)).contains("unterminated"));
}

#[test]
fn invalid_escape() {
    let mut t = notch().create(src("\"invalid\\z\""));
    assert_eq!(first_note(&err(&mut t)), "invalid escape 'z'");
    // escaping the other quote kind is invalid
    let mut t = notch().create(src("'a\\\"'"));
    assert!(first_note(&err(&mut t)).starts_with("invalid escape"));
    // backslash at end of input
    let mut t = notch().create(src("\"abc\\"));
    assert!(first_note(&err(&mut t)).starts_with("invalid escape, expected something after"));
}

#[test]
fn integers() {
    let r = all(&notch(), "123 0xff 0b101 0o77 0 007");
    let ints: Vec<_> = r
        .iter()
        .filter(|k| k.0 == "int")
        .map(|k| (k.1.clone(), k.2, k.3))
        .collect();
    assert_eq!(
        ints,
        vec![
            ("123".into(), 0, 3),
            ("255".into(), 4, 8),
            ("5".into(), 9, 14),
            ("63".into(), 15, 19),
            ("0".into(), 20, 21),
            ("7".into(), 22, 25),
        ]
    );
}

#[test]
fn integer_values() {
    let mut t = Tokenizer::new()
        .with_token_type("int", INT)
        .create(src("0xff"));
    assert_eq!(t.next_token().unwrap().unwrap().as_int(), Some(255));
}

#[test]
fn integer_errors() {
    let mut t = notch().create(src("2147483648"));
    assert_eq!(
        first_note(&err(&mut t)),
        "number too large: 2147483648 exceeds the maximum integer value"
    );
    let mut t = notch().create(src("0x"));
    assert!(first_note(&err(&mut t)).starts_with("number too large"));
    let mut t = notch().create(src("2147483647"));
    assert_eq!(t.next_token().unwrap().unwrap().as_int(), Some(i32::MAX));
}

#[test]
fn booleans() {
    let mut t = notch().create(src("true false truex"));
    let a = t.next_token().unwrap().unwrap();
    assert_eq!(
        (a.kind.to_string(), a.as_bool(), a.span.end.index),
        ("bool".into(), Some(true), 4)
    );
    t.next_token().unwrap();
    let b = t.next_token().unwrap().unwrap();
    assert_eq!(
        (b.kind.to_string(), b.as_bool()),
        ("bool".into(), Some(false))
    );
    t.next_token().unwrap();
    let c = t.next_token().unwrap().unwrap();
    assert_eq!(
        (c.kind.to_string(), c.str()),
        ("ident".into(), "truex".into())
    );
}

#[test]
fn punctuation_via_common() {
    let r = all(&notch(), "( ) [ ] { }");
    let toks: Vec<_> = r.iter().filter(|k| k.0 != "_ws").collect();
    let want = ["(", ")", "[", "]", "{", "}"];
    assert_eq!(toks.len(), 6);
    for (i, w) in want.iter().enumerate() {
        assert_eq!(toks[i].0, *w);
        assert_eq!(toks[i].1, *w);
        assert_eq!(toks[i].2, i * 2);
        assert_eq!(toks[i].3, i * 2 + 1);
    }
}

#[test]
fn operators_longest_match() {
    let r = all(&notch(), ">>>=>>=<<=->??.");
    let kinds: Vec<_> = r.iter().map(|k| k.0.as_str()).collect();
    assert_eq!(kinds, [">>>", "=", ">>=", "<<=", "->", "??", "."]);
}

#[test]
fn common_order_and_display() {
    let c = LiteralTokenType::common();
    assert_eq!(c.len(), 49);
    assert_eq!(c[0].0, "~");
    assert_eq!(c[2].0, "||");
    assert_eq!(c[48].0, "!");
    assert_eq!(
        LiteralTokenType::new("a\"b").to_string(),
        "Literal(\"a\\\"b\")"
    );
}

fn double(s: &str) -> Option<TokenValue> {
    let mut t = notch().create(src(s));
    let k = t.next_token().ok()??;
    (k.kind == "decimal").then_some(k.value)
}

#[test]
fn decimals() {
    assert_eq!(double("1.5"), Some(TokenValue::Double(1.5)));
    assert_eq!(double("0.25"), Some(TokenValue::Double(0.25)));
    assert_eq!(double(".5"), Some(TokenValue::Double(0.5)));
    assert_eq!(double("1e10"), Some(TokenValue::Double(1e10)));
    assert_eq!(double("1.5e-3"), Some(TokenValue::Double(1.5e-3)));
    assert_eq!(double("2E+4"), Some(TokenValue::Double(2e4)));
    assert_eq!(double("1.5f"), Some(TokenValue::Float(1.5)));
    assert_eq!(double("3F"), Some(TokenValue::Float(3.0)));
    assert_eq!(double("3d"), Some(TokenValue::Double(3.0)));
    assert_eq!(double("42"), None);
    assert_eq!(double("0x1f"), None);
}

#[test]
fn decimal_rewind_rules() {
    // `1.foo` -> int, dot, ident
    let r = all(&notch(), "1.foo");
    let kinds: Vec<_> = r.iter().map(|k| k.0.as_str()).collect();
    assert_eq!(kinds, ["int", ".", "ident"]);
    // `1.` -> int, dot
    let r = all(&notch(), "1.");
    assert_eq!(
        r.iter().map(|k| k.0.as_str()).collect::<Vec<_>>(),
        ["int", "."]
    );
    // `1e` -> int, ident
    let r = all(&notch(), "1e");
    assert_eq!(
        r.iter().map(|k| k.0.as_str()).collect::<Vec<_>>(),
        ["int", "ident"]
    );
    // `1ex`: not a decimal either
    let r = all(&notch(), "1ex");
    assert_eq!(
        r.iter().map(|k| k.0.as_str()).collect::<Vec<_>>(),
        ["int", "ident"]
    );
    // `a.5` -> ident, dot, int (dot after an ident cannot start a decimal)
    let r = all(&notch(), "a.5");
    assert_eq!(
        r.iter().map(|k| k.0.as_str()).collect::<Vec<_>>(),
        ["ident", ".", "int"]
    );
    // `x = .5` -> decimal
    let r = all(&notch(), "x = .5");
    assert_eq!(r.last().unwrap().0, "decimal");
    // `1.5x` is not a decimal (ident part follows)
    let r = all(&notch(), "1.5x");
    assert_eq!(
        r.iter().map(|k| k.0.as_str()).collect::<Vec<_>>(),
        ["int", ".", "int", "ident"]
    );
}

#[test]
fn comments() {
    let r = all(&notch(), "# pound\n// c line\n/* block\n x */ a");
    let c: Vec<_> = r
        .iter()
        .filter(|k| k.0 == "_comment")
        .map(|k| k.1.clone())
        .collect();
    assert_eq!(c, [" pound", " c line", " block\n x "]);
    assert_eq!(r.last().unwrap().1, "a");
}

#[test]
fn unclosed_comment() {
    let mut t = notch().create(src("x /* never closed"));
    t.next_token().unwrap();
    t.next_token().unwrap();
    let e = err(&mut t);
    assert_eq!(
        first_note(&e),
        "unclosed comment, expected a corresponding */"
    );
    assert_eq!(e.diagnostic.spans()[0].start.index, 2);
    assert_eq!(e.diagnostic.spans()[0].end.index, 4);
}

#[test]
fn unicode_idents() {
    let r = all(&notch(), "café naïve résumé");
    let idents: Vec<_> = r
        .iter()
        .filter(|k| k.0 == "ident")
        .map(|k| k.1.as_str())
        .collect();
    assert_eq!(idents, ["café", "naïve", "résumé"]);
}

#[test]
fn ident_chars() {
    let r = all(&notch(), "_a $b c1$_");
    let idents: Vec<_> = r
        .iter()
        .filter(|k| k.0 == "ident")
        .map(|k| k.1.as_str())
        .collect();
    assert_eq!(idents, ["_a", "$b", "c1$_"]);
}

#[test]
fn keywords() {
    let kw = KeywordTokenType::new(
        IDENT,
        ["if", "else"].iter().map(|s| s.to_string()).collect(),
    );
    let t = Tokenizer::new()
        .with_token_type("kw", kw)
        .with_token_type("ident", IDENT)
        .with_token_type("_ws", WHITESPACE);
    let r = all(&t, "if iffy else");
    let kinds: Vec<_> = r
        .iter()
        .filter(|k| k.0 != "_ws")
        .map(|k| k.0.as_str())
        .collect();
    assert_eq!(kinds, ["kw", "ident", "kw"]);
}

#[test]
fn token_stream() {
    let t = Tokenizer::new()
        .with_token_type("ident", IDENT)
        .with_token_type("_ws", WHITESPACE);
    let r = all(&t, "hello world");
    assert_eq!(
        r.iter().map(|k| k.1.as_str()).collect::<Vec<_>>(),
        ["hello", " ", "world"]
    );
}

#[test]
fn tokenize_with_terminal() {
    let mut t = Tokenizer::new()
        .with_token_type("ident", IDENT)
        .with_token_type("_ws", WHITESPACE)
        .with_token_type(":", LiteralTokenType::new(":"))
        .create(src("start middle : end"));
    assert_eq!(t.next_token().unwrap().unwrap().str(), "start");
    let s = t.tokenize(&[":"]).unwrap();
    let v: Vec<_> = s.tokens().iter().map(|k| k.str()).collect();
    assert_eq!(v, [" ", "middle", " "]);
}

#[test]
fn unexpected_character() {
    let t = Tokenizer::new()
        .with_token_type("ident", IDENT)
        .create(src("@#$"));
    let e = t.clone().tokenize(&[]).unwrap_err();
    assert!(first_note(&e).contains("unexpected character '@'"));
}

#[test]
fn infinite_loop_detection() {
    let broken = |_: &mut Tokenizer| -> Result<Option<TokenData>, TokenizeError> {
        Ok(Some(TokenData::empty()))
    };
    let mut t = Tokenizer::new()
        .with_token_type("broken", broken)
        .create(src("test"));
    let e = t.tokenize(&[]).unwrap_err();
    assert!(e.to_string().contains("infinite loop"));
    assert!(first_note(&e).contains("infinite loop"));
}

#[test]
fn custom_type_via_trait() {
    struct Dollar;
    impl TokenType for Dollar {
        fn tokenize(&self, t: &mut Tokenizer) -> Result<Option<TokenData>, TokenizeError> {
            Ok(t.take_char('$').then(TokenData::empty))
        }
    }
    let t = Tokenizer::new().with_token_type("d", Dollar);
    assert_eq!(all(&t, "$$").len(), 2);
}

#[test]
fn empty_source() {
    let mut t = Tokenizer::new()
        .with_token_type("ident", IDENT)
        .create(src(""));
    assert!(t.at_end());
    assert!(t.next_token().unwrap().is_none());
    assert!(t.peek_token().unwrap().is_none());
    assert!(t.tokenize(&[]).unwrap().tokens().is_empty());
}

#[test]
fn whitespace_only() {
    let r = all(&notch(), "   \t\n  ");
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].1, "   \t\n  ");
}

#[test]
fn multiline_locations() {
    let mut t = Tokenizer::new()
        .with_token_type("ident", IDENT)
        .create(src("first\nsecond\nthird"));
    for line in 1..=3 {
        let k = t.next_token().unwrap().unwrap();
        assert_eq!((k.start().line, k.start().column), (line, 1));
        t.take();
    }
}

#[test]
fn tokenizer_display() {
    let mut t = Tokenizer::new().create(src("hello world"));
    assert_eq!(t.to_string(), "*hello world");
    t.take_n(6);
    assert_eq!(t.to_string(), "hello *world");
}

#[test]
fn char_level_ops() {
    let mut t = Tokenizer::new().create(src("hello world end"));
    assert_eq!(t.peek(), Some('h'));
    assert!(t.peek_str("hello"));
    assert_eq!(t.seek_char(' '), "hello");
    assert_eq!(t.try_seek_str(" "), Some("world".into()));
    assert_eq!(t.try_seek_str(":"), None);
    assert!(t.at_end());
}

#[test]
fn large_input() {
    let s: String = (0..1000).map(|i| format!("token{i} ")).collect();
    let t = Tokenizer::new()
        .with_token_type("ident", IDENT)
        .with_token_type("_ws", WHITESPACE);
    let stream = t.tokenize_source(src(s.trim()), &[]).unwrap();
    assert_eq!(stream.size(), 1999);
    assert_eq!(stream.tokens()[0].str(), "token0");
    assert_eq!(stream.tokens()[1998].str(), "token999");
}
