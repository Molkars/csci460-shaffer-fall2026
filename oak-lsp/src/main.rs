//! `oak-lsp`: a language server for oak, speaking LSP over stdio.
//!
//! Diagnostics come from the real compiler front end (`oakc`). Everything
//! else is built on one shared type inference, [`infer`]: the static type and
//! origin of any place or expression, with scoped locals, computed from the
//! tokens of the open file plus the declarations of it, of the implicitly
//! imported `core.oak` and of the files its header names (`// oak: import
//! <path>`, `// oak: embed <NAME>`, see `oakc::header`), so it keeps working
//! on code that does not parse.
//!
//! - hover: type and facts for locals, parameters, loop variables, fields,
//!   bit-fields, `$` properties, types, statics, consts, fns, asm macros,
//!   keywords ([`analysis`]);
//! - definition, type definition, references, rename ([`analysis`], [`server`]);
//! - completion: members after `.` (and only `$` properties after `$`), the
//!   unset fields of a `{: T .| }` literal, registers, `@statics`, types, and
//!   scoped locals, keywords and declarations ([`completion`]).
//!
//! Chisel sources are `Rc` based, so everything runs on one thread and syntax
//! trees are rebuilt per request.

mod analysis;
mod completion;
mod convert;
mod docs;
mod infer;
mod server;
#[cfg(test)]
mod tests;

fn main() {
    if let Err(e) = server::run() {
        eprintln!("oak-lsp: {e}");
        std::process::exit(1);
    }
}
