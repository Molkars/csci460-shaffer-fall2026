use chisel::{BasicParser, Parser, Token, TokenData, TokenizeError, Tokenizer, impl_parser};

type R = Result<Option<TokenData>, TokenizeError>;

fn tk() -> Tokenizer {
    Tokenizer::new()
        .with_token_type("_ws", |t: &mut Tokenizer| -> R {
            let mut any = false;
            while t.take_if(|c| c == ' ') {
                any = true;
            }
            Ok(any.then(TokenData::empty))
        })
        .with_token_type("ident", |t: &mut Tokenizer| -> R {
            let mut s = String::new();
            while t.peek().is_some_and(|c| c.is_ascii_alphabetic()) {
                s.push(t.take().unwrap());
            }
            Ok((!s.is_empty()).then(|| TokenData::str(&s)))
        })
        .with_token_type("num", |t: &mut Tokenizer| -> R {
            let mut s = String::new();
            while t.peek().is_some_and(|c| c.is_ascii_digit()) {
                s.push(t.take().unwrap());
            }
            Ok((!s.is_empty()).then(|| TokenData::str(&s)))
        })
        .with_token_type("semi", |t: &mut Tokenizer| -> R {
            Ok(t.take_char(';').then(TokenData::empty))
        })
}

#[derive(Clone, Default)]
struct MyParser {
    inner: BasicParser,
    my_state: bool,
}
impl_parser!(MyParser, inner);

fn basic(line: &str) -> BasicParser {
    BasicParser::default().parse_line(&tk(), line).unwrap()
}

fn my(line: &str) -> MyParser {
    let mut p = MyParser {
        my_state: true,
        ..Default::default()
    };
    p.inner.add_ignored("_ws");
    p.parse_line(&tk(), line).unwrap()
}

#[test]
fn parse_line_keeps_state() {
    let p = my("a 1");
    assert!(p.my_state);
    assert_eq!(p.source_id(), "line");
    assert_eq!(p.core().tokens.size(), 3);
}

#[test]
fn fork_clone_with_core_independent() {
    let mut a = my("a b c");
    let mut f = a.fork();
    let mut c = a.clone();
    assert!(f.my_state && c.my_state);
    assert_eq!(a.take().unwrap().str(), "a");
    assert_eq!(a.take().unwrap().str(), "b");
    assert_eq!(f.take().unwrap().str(), "a");
    assert_eq!(c.peek().unwrap().str(), "a");
    let w = a.with_core(basic("x"));
    assert!(w.my_state);
    assert_eq!(w.core().tokens.size(), 1);
}

#[derive(Clone, Default)]
struct Commas {
    inner: BasicParser,
    flag: bool,
}
impl_parser!(Commas { inner, flag: true });

#[test]
fn explicit_defaults_form() {
    let p = Commas::from_core(basic("a"));
    assert!(p.flag);
}

#[derive(Clone, Default)]
struct SemiIgnorer {
    inner: BasicParser,
}
impl_parser!(SemiIgnorer, inner);
impl SemiIgnorer {
    fn is_ignored_impl(t: &Token) -> bool {
        t.kind == "_ws" || t.kind == "semi"
    }
}

#[derive(Clone, Default)]
struct Over(SemiIgnorer);
impl Parser for Over {
    fn core(&self) -> &BasicParser {
        &self.0.inner
    }
    fn core_mut(&mut self) -> &mut BasicParser {
        &mut self.0.inner
    }
    fn from_core(core: BasicParser) -> Self {
        Over(SemiIgnorer { inner: core })
    }
    fn is_ignored(&self, t: &Token) -> bool {
        SemiIgnorer::is_ignored_impl(t)
    }
}

#[test]
fn override_is_ignored() {
    let mut p = Over::default().parse_line(&tk(), "; a ;; b 1").unwrap();
    assert!(p.peek_type("ident"));
    assert_eq!(p.peek_next().str(), "b");
    assert_eq!(p.take().unwrap().str(), "a");
    assert_eq!(p.consume(&["ident"]).unwrap().str(), "b");
    assert!(p.take_type("num"));
    assert!(p.at_end());
    assert!(p.take().is_none());
    // default parser does not ignore semi
    let mut q = my("; a");
    assert!(q.peek_type("semi"));
}

#[test]
fn ignore_guard_adds_and_removes() {
    let mut p = basic("a 1");
    assert!(p.peek_type("ident"));
    p.take();
    assert!(p.peek_type("_ws"));
    {
        let mut g = p.ignore_types(&["_ws"]);
        assert!(g.core().ignored.contains(&"_ws".into()));
        assert!(g.peek_type("num"));
    }
    assert!(p.core().ignored.is_empty());

    // pre-existing types survive
    let mut p = my("a 1");
    {
        let _g = p.ignore_types(&["_ws", "num"]);
    }
    assert!(p.core().ignored.contains(&"_ws".into()));
    assert!(!p.core().ignored.contains(&"num".into()));
    let r = p.with_ignored(&["ident"], |p| p.peek_type("num"));
    assert!(r);
}

#[test]
fn require_and_expect_errors() {
    let mut p = my("a 1");
    let e = p.require("num", "need a number").unwrap_err().to_string();
    assert!(e.contains("need a number"), "{e}");
    assert!(e.contains("instead found \"ident\""), "{e}");
    let e = p.expect("num", "expected num").unwrap_err().to_string();
    assert!(e.contains("expected num"), "{e}");
    assert_eq!(p.require("ident", "x").unwrap().str(), "a");
    assert_eq!(p.expect("num", "x").unwrap().str(), "1");
    let e = p.require("num", "more").unwrap_err().to_string();
    assert!(e.contains("instead found \"eoi\""), "{e}");
}

#[test]
fn end_tokens_virtual_eof() {
    let mut p = my("a ; b");
    p.with_end_tokens(&["semi"], |p| {
        assert_eq!(p.take().unwrap().str(), "a");
        assert!(p.at_end());
        assert!(p.take().is_none());
        assert!(!p.peek_type("semi"));
        assert_eq!(p.current_token().kind, "eoi");
    });
    assert!(!p.at_end());
    assert!(p.take_type("semi"));
    assert_eq!(p.take().unwrap().str(), "b");
}

#[test]
fn checkpoint_restore() {
    let mut p = my("a 1 b");
    let cp = p.checkpoint();
    assert!(p.take_type("ident"));
    assert!(p.take_type("num"));
    assert_eq!(p.last_token().kind, "num");
    p.restore(cp);
    assert_eq!(p.last_token().kind, "soi");
    assert_eq!(p.take().unwrap().str(), "a");
}

#[test]
fn sub_parser_lex_rest() {
    let mut p = my("a 1 b");
    let mut s = p.sub_parser(2..5);
    assert_eq!(s.take().unwrap().str(), "1");
    assert!(s.my_state);
    p.take();
    let t = p.current_token();
    assert_eq!(p.lex(t.span.start, t.span.end), "1");
    let _ = p.rest_span();
}
