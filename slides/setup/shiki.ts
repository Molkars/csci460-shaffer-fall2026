import { defineShikiSetup } from '@slidev/types'

// A small TextMate grammar for Oak, so Oak snippets are not highlighted as
// Rust. Registers ($cr), link-time addresses (@NAME) and macros (enter!) are
// each one token, which also keeps Magic Move from splitting `$` off a register
// and sliding it onto another one.
const oak = {
  name: 'oak',
  scopeName: 'source.oak',
  patterns: [
    { name: 'comment.line.double-slash.oak', match: '//.*$' },
    // elided code: grey like a comment
    { name: 'comment.block.ellipsis.oak', match: '\\.\\.\\.' },
    { name: 'string.quoted.double.oak', match: '"[^"]*"' },
    // NAME fn / asm / struct / union / const / static: the declared name
    {
      match: '^([A-Za-z_][A-Za-z0-9_]*)\\s+(fn|asm|struct|union|const|static)\\b',
      captures: {
        1: { name: 'entity.name.function.oak' },
        2: { name: 'storage.type.oak' },
      },
    },
    { name: 'keyword.control.oak', match: '\\b(let|if|else|for|while|loop|match|return|break|continue|as)\\b' },
    { name: 'storage.type.oak', match: '\\b(fn|asm|struct|union|const|static|ptr|align)\\b' },
    { name: 'support.type.oak', match: '\\b(u8|u16|u32|usz|i8|i16|i32|bool)\\b' },
    { name: 'variable.language.register.oak', match: '\\$[A-Za-z_][A-Za-z0-9_]*' },
    { name: 'constant.other.address.oak', match: '@[A-Za-z_][A-Za-z0-9_]*' },
    { name: 'entity.name.function.macro.oak', match: '\\b[A-Za-z_][A-Za-z0-9_]*!' },
    { name: 'entity.name.function.oak', match: '\\b[A-Za-z_][A-Za-z0-9_]*(?=\\()' },
    { name: 'constant.numeric.oak', match: '\\b(0x[0-9A-Fa-f_]+|[0-9][0-9_]*)\\b' },
    { name: 'keyword.operator.oak', match: '=>|<=|>=|==|!=|<<|>>|[-+*/&|^<>=]' },
  ],
}

// higher-contrast light theme than the default
export default defineShikiSetup(() => ({
  themes: { dark: 'github-dark', light: 'github-light' },
  langs: ['rust', 'ts', 'js', 'markdown', 'md', 'vue', 'html', 'css', 'bash', oak as any],
}))
