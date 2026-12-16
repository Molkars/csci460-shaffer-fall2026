//! Proc-macros for `ash-asm`.
//!
//! ```ignore
//! instructions! {
//!     /// do-nothing for a cycle
//!     Nop: "1000 0000 0000 0010";
//!     /// mov data from `src` to `dst`
//!     Mov32(DataRegister, DataRegister): "0000 0000 aaaa bbbb";
//!     /// store the immediate into `dst`
//!     MovImm32(DataRegister, u32): "0000 0011 aaaa 0000 +2";
//! }
//! ```
//!
//! Pattern grammar (16 bits, MSB first, whitespace ignored):
//! * `0` / `1`  - fixed bits, they form `INFO.mask` / `INFO.value`
//! * `a` `b` `c` `i` `v` - operand bits, each letter one contiguous run.
//!   `a`/`b` are data registers (`OperandType::Register`, the field type must be
//!   `DataRegister`), `c` is a control register (`OperandType::ControlRegister`,
//!   the field type must be `ControlRegister`), `i` is an immediate and `v` an
//!   address (both cast to the field's integer type).
//!   The letters map to the tuple fields in the order they appear in the pattern,
//!   left to right (most significant bits first).
//! * `+N`       - (optional suffix) the instruction is followed by `N` extra 16-bit words.
//!   They hold the tuple fields that have no letter, in order: `u16` takes one
//!   word, `u32` takes two (`d0` = low half, `d1` = high half).
//!
//! `Instruction::INFO` holds the metadata: `name` is the struct name, `mnemonic` its lowercase
//! form and `desc` the doc comment. `operands` is derived from the letters (plus `Immediate`
//! for every extra-word field).
//!
//! The generated code refers to `crate::Instruction`, `crate::DecodeError` and
//! `crate::EncodeError`, so it is meant to be invoked from the root of `ash-asm`.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::{
    Attribute, Error, Expr, Ident, Lit, LitStr, Meta, Result, Token, Type,
    parse::{Parse, ParseStream},
    parse_macro_input,
    punctuated::Punctuated,
};

struct Instr {
    attrs: Vec<Attribute>,
    name: Ident,
    fields: Vec<Type>,
    pattern: LitStr,
}

struct Instrs(Vec<Instr>);

impl Parse for Instrs {
    fn parse(input: ParseStream) -> Result<Self> {
        let mut out = Vec::new();
        while !input.is_empty() {
            let attrs = input.call(Attribute::parse_outer)?;
            for a in &attrs {
                if !a.path().is_ident("doc") {
                    return Err(Error::new_spanned(a, "only doc comments are allowed here"));
                }
            }
            let name: Ident = input.parse()?;
            let mut fields = Vec::new();
            if input.peek(syn::token::Paren) {
                let content;
                syn::parenthesized!(content in input);
                let tys = Punctuated::<Type, Token![,]>::parse_terminated(&content)?;
                fields = tys.into_iter().collect();
            }
            input.parse::<Token![:]>()?;
            let pattern: LitStr = input.parse()?;
            input.parse::<Token![;]>()?;
            out.push(Instr {
                attrs,
                name,
                fields,
                pattern,
            });
        }
        Ok(Instrs(out))
    }
}

/// a run of operand bits
struct Operand {
    letter: char,
    shift: u32,
    width: u32,
}

impl Operand {
    fn kind(&self) -> TokenStream2 {
        match self.letter {
            'a' | 'b' => quote! { crate::OperandType::Register },
            'c' => quote! { crate::OperandType::ControlRegister },
            'i' => quote! { crate::OperandType::Immediate },
            _ => quote! { crate::OperandType::Address },
        }
    }
}

struct Pattern {
    mask: u16,
    value: u16,
    operands: Vec<Operand>,
    extra_words: u32,
}

fn parse_pattern(lit: &LitStr) -> Result<Pattern> {
    let text = lit.value();
    let err = |m: &str| Error::new(lit.span(), m);

    let (bits, extra) = match text.split_once('+') {
        Some((b, e)) => {
            let n: u32 = e
                .trim()
                .parse()
                .map_err(|_| err("expected a number after `+`"))?;
            (b, n)
        }
        None => (text.as_str(), 0),
    };
    let bits: Vec<char> = bits.chars().filter(|c| !c.is_whitespace()).collect();
    if bits.len() != 16 {
        return Err(err(&format!(
            "pattern must have 16 bits, found {}",
            bits.len()
        )));
    }

    let (mut mask, mut value) = (0u16, 0u16);
    // letter -> (min shift, max shift, count)
    let mut letters: std::collections::BTreeMap<char, (u32, u32, u32)> = Default::default();
    for (i, &c) in bits.iter().enumerate() {
        let shift = 15 - i as u32;
        match c {
            '0' => mask |= 1 << shift,
            '1' => {
                mask |= 1 << shift;
                value |= 1 << shift;
            }
            'a' | 'b' | 'c' | 'i' | 'v' => {
                let e = letters.entry(c).or_insert((shift, shift, 0));
                e.0 = e.0.min(shift);
                e.1 = e.1.max(shift);
                e.2 += 1;
            }
            _ => {
                return Err(err(&format!(
                    "unexpected `{c}` in pattern (operands are a, b = data register, c = control register, i = immediate, v = address)"
                )));
            }
        }
    }

    let mut operands = Vec::new();
    for (c, (lo, hi, count)) in letters {
        if hi - lo + 1 != count {
            return Err(err(&format!(
                "operand `{c}` must be a single contiguous run of bits"
            )));
        }
        operands.push(Operand {
            letter: c,
            shift: lo,
            width: count,
        });
    }
    // tuple fields follow the pattern left to right (most significant first)
    operands.sort_by_key(|o| std::cmp::Reverse(o.shift));
    Ok(Pattern {
        mask,
        value,
        operands,
        extra_words: extra,
    })
}

fn type_ident(ty: &Type) -> Option<String> {
    match ty {
        Type::Path(p) => p.path.segments.last().map(|s| s.ident.to_string()),
        _ => None,
    }
}

fn doc_string(attrs: &[Attribute]) -> String {
    let lines: Vec<String> = attrs
        .iter()
        .filter_map(|a| match &a.meta {
            Meta::NameValue(nv) => match &nv.value {
                Expr::Lit(l) => match &l.lit {
                    Lit::Str(s) => Some(s.value().trim().to_string()),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        })
        .collect();
    lines.join("\n")
}

fn expand_one(i: &Instr) -> Result<TokenStream2> {
    let Instr {
        attrs,
        name,
        fields,
        pattern,
    } = i;
    let pat = parse_pattern(pattern)?;
    let (mask, value) = (pat.mask, pat.value);

    let lettered = pat.operands.len();
    if fields.len() < lettered {
        return Err(Error::new(
            pattern.span(),
            format!(
                "pattern has {lettered} operand letter(s) but `{name}` has only {} field(s)",
                fields.len()
            ),
        ));
    }

    // a letter's field type must match what the letter means
    for (op, ty) in pat.operands.iter().zip(fields) {
        let want = match op.letter {
            'a' | 'b' => Some("DataRegister"),
            'c' => Some("ControlRegister"),
            _ => None,
        };
        if let Some(want) = want
            && type_ident(ty).as_deref() != Some(want)
        {
            return Err(Error::new_spanned(
                ty,
                format!(
                    "operand `{}` is a register field and must be `{want}`",
                    op.letter
                ),
            ));
        }
    }

    // fields without a letter live in the extra words
    let mut words = 0u32;
    for ty in &fields[lettered..] {
        words += match type_ident(ty).as_deref() {
            Some("u16") => 1,
            Some("u32") => 2,
            _ => {
                return Err(Error::new_spanned(
                    ty,
                    "a field without an operand letter is an immediate and must be `u16` or `u32`",
                ));
            }
        };
    }
    if words != pat.extra_words {
        return Err(Error::new(
            pattern.span(),
            format!(
                "`{name}`'s immediates take {words} extra word(s) but the pattern declares +{}",
                pat.extra_words
            ),
        ));
    }
    if words > 2 {
        return Err(Error::new(
            pattern.span(),
            "at most 2 extra words (d0, d1) are supported",
        ));
    }

    let ident = name.to_string();
    let mnemonic = ident.to_lowercase();
    let operand_kinds: Vec<TokenStream2> = pat
        .operands
        .iter()
        .map(Operand::kind)
        .chain(
            fields[lettered..]
                .iter()
                .map(|_| quote! { crate::OperandType::Immediate }),
        )
        .collect();
    let desc = doc_string(attrs);
    let size = 1 + words;

    let idx: Vec<syn::Index> = (0..fields.len()).map(syn::Index::from).collect();
    let vars: Vec<Ident> = (0..fields.len()).map(|n| format_ident!("f{n}")).collect();

    // decode each field
    let mut decode_fields = Vec::new();
    for (n, ty) in fields.iter().enumerate() {
        let var = &vars[n];
        if let Some(op) = pat.operands.get(n) {
            let (shift, width) = (op.shift, op.width);
            let bitmask = ((1u32 << width) - 1) as u16;
            let raw = quote! { ((insr >> #shift) & #bitmask) };
            decode_fields.push(if matches!(op.letter, 'a' | 'b' | 'c') {
                quote! {
                    let #var = <#ty as ::core::convert::TryFrom<u16>>::try_from(#raw)
                        .map_err(|v| crate::DecodeError::UnknownRegister(insr, v))?;
                }
            } else {
                quote! { let #var = #raw as #ty; }
            });
        }
    }
    // immediates, consuming d0 then d1
    let mut next_word = 0usize;
    let dwords = [format_ident!("d0"), format_ident!("d1")];
    for (n, ty) in fields.iter().enumerate().skip(lettered) {
        let var = &vars[n];
        if type_ident(ty).as_deref() == Some("u16") {
            let d = &dwords[next_word];
            next_word += 1;
            decode_fields.push(quote! { let #var: u16 = #d; });
        } else {
            let (lo, hi) = (&dwords[next_word], &dwords[next_word + 1]);
            next_word += 2;
            decode_fields.push(quote! { let #var: u32 = (#lo as u32) | ((#hi as u32) << 16); });
        }
    }

    // encode
    let mut encode_ops = Vec::new();
    for (n, op) in pat.operands.iter().enumerate() {
        let (shift, width) = (op.shift, op.width);
        let bitmask = ((1u32 << width) - 1) as u16;
        let i = &idx[n];
        encode_ops.push(quote! { word |= ((self.#i as u16) & #bitmask) << #shift; });
    }
    let mut encode_words = Vec::new();
    for (n, ty) in fields.iter().enumerate().skip(lettered) {
        let i = &idx[n];
        if type_ident(ty).as_deref() == Some("u16") {
            encode_words.push(quote! { bytes.extend_from_slice(&self.#i.to_le_bytes()); });
        } else {
            encode_words.push(quote! {
                bytes.extend_from_slice(&((self.#i & 0xFFFF) as u16).to_le_bytes());
                bytes.extend_from_slice(&((self.#i >> 16) as u16).to_le_bytes());
            });
        }
    }

    // build from assembler operands, checking kinds and ranges
    let mut build_fields = Vec::new();
    for (n, ty) in fields.iter().enumerate() {
        let var = &vars[n];
        if let Some(op) = pat.operands.get(n) {
            if op.letter == 'c' {
                build_fields.push(quote! {
                    let #var = match ops[#n] {
                        crate::Operand::Ctl(r) => <#ty as ::core::convert::TryFrom<u16>>::try_from(r as u16)
                            .map_err(|_| crate::BuildError::BadRegister(#n))?,
                        _ => return Err(crate::BuildError::Expected(#n, crate::OperandType::ControlRegister)),
                    };
                });
            } else if matches!(op.letter, 'a' | 'b') {
                build_fields.push(quote! {
                    let #var = match ops[#n] {
                        crate::Operand::Reg(r) => <#ty as ::core::convert::TryFrom<u16>>::try_from(r as u16)
                            .map_err(|_| crate::BuildError::BadRegister(#n))?,
                        _ => return Err(crate::BuildError::Expected(#n, crate::OperandType::Register)),
                    };
                });
            } else {
                let max = ((1u32 << op.width) - 1) as i128;
                build_fields.push(quote! {
                    let #var = crate::operand_int(#n, ops[#n], 0, #max)? as #ty;
                });
            }
        } else if type_ident(ty).as_deref() == Some("u16") {
            build_fields.push(quote! {
                let #var = crate::operand_int(#n, ops[#n], -0x8000, 0xFFFF)? as u16;
            });
        } else {
            build_fields.push(quote! {
                let #var = crate::operand_int(#n, ops[#n], -0x8000_0000, 0xFFFF_FFFF)? as u32;
            });
        }
    }

    let (def, build) = if fields.is_empty() {
        (quote! { pub struct #name; }, quote! { #name })
    } else {
        (
            quote! { pub struct #name(#(pub #fields),*); },
            quote! { #name(#(#vars),*) },
        )
    };

    Ok(quote! {
        #(#attrs)*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #def

        impl crate::Instruction for #name {
            const INFO: crate::InstructionInfo = crate::InstructionInfo {
                name: #ident,
                mnemonic: #mnemonic,
                desc: #desc,
                mask: #mask,
                value: #value,
                operands: &[#(#operand_kinds),*],
                decode: |insr, d0, d1| {
                    <#name as crate::Instruction>::decode(insr, d0, d1).map(InstructionData::#name)
                },
                build: |ops| {
                    #(#build_fields)*
                    Ok(InstructionData::#name(#build))
                },
            };

            fn size(&self) -> u32 {
                #size
            }

            #[allow(unused_mut, unused_variables)]
            fn encode(&self, bytes: &mut ::std::vec::Vec<u8>) -> ::core::result::Result<(), crate::EncodeError> {
                let mut word: u16 = #value;
                #(#encode_ops)*
                bytes.extend_from_slice(&word.to_le_bytes());
                #(#encode_words)*
                Ok(())
            }

            #[allow(unused_variables)]
            fn decode(insr: u16, d0: u16, d1: u16) -> ::core::result::Result<Self, crate::DecodeError> {
                #(#decode_fields)*
                Ok(#build)
            }
        }
    })
}

#[proc_macro]
pub fn instructions(input: TokenStream) -> TokenStream {
    let Instrs(list) = parse_macro_input!(input as Instrs);

    let mut structs = Vec::new();
    for i in &list {
        match expand_one(i) {
            Ok(ts) => structs.push(ts),
            Err(e) => return e.to_compile_error().into(),
        }
    }

    let names: Vec<&Ident> = list.iter().map(|i| &i.name).collect();
    let count = names.len();
    let indices: Vec<usize> = (0..count).collect();
    let docs: Vec<&Vec<Attribute>> = list.iter().map(|i| &i.attrs).collect();

    quote! {
        #(#structs)*

        /// every instruction in the language
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum InstructionData {
            #(
                #(#docs)*
                #names(#names),
            )*
        }

        /// metadata for every instruction, in declaration order
        pub static INSTRUCTIONS: [crate::InstructionInfo; #count] = [
            #( <#names as crate::Instruction>::INFO, )*
        ];

        #(
            impl ::core::convert::From<#names> for InstructionData {
                fn from(v: #names) -> Self {
                    Self::#names(v)
                }
            }
        )*

        impl InstructionData {
            /// decode the instruction starting with `insr`; `d0`/`d1` are the following words
            pub fn decode(insr: u16, d0: u16, d1: u16) -> ::core::result::Result<Self, crate::DecodeError> {
                #(
                    if <#names as crate::Instruction>::matches(insr) {
                        return <#names as crate::Instruction>::decode(insr, d0, d1).map(Self::#names);
                    }
                )*
                Err(crate::DecodeError::UnknownInstruction(insr))
            }

            pub fn encode(&self, bytes: &mut ::std::vec::Vec<u8>) -> ::core::result::Result<(), crate::EncodeError> {
                match self {
                    #( Self::#names(i) => crate::Instruction::encode(i, bytes), )*
                }
            }

            /// length in 16-bit words
            pub fn size(&self) -> u32 {
                match self {
                    #( Self::#names(i) => crate::Instruction::size(i), )*
                }
            }

            /// static description of this instruction
            pub fn info(&self) -> &'static crate::InstructionInfo {
                match self {
                    #( Self::#names(_) => &INSTRUCTIONS[#indices], )*
                }
            }
        }
    }
    .into()
}
