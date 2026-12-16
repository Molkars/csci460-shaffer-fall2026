#include "tree_sitter/parser.h"

enum TokenType { NEWLINE };

void *tree_sitter_oak_external_scanner_create(void) { return NULL; }
void tree_sitter_oak_external_scanner_destroy(void *payload) { (void)payload; }
unsigned tree_sitter_oak_external_scanner_serialize(void *payload, char *buffer) {
  (void)payload;
  (void)buffer;
  return 0;
}
void tree_sitter_oak_external_scanner_deserialize(void *payload, const char *buffer, unsigned length) {
  (void)payload;
  (void)buffer;
  (void)length;
}

// A newline is a token only where the grammar asks for one. Spaces before it
// and a trailing `\r` are skipped; comments are left to the internal lexer,
// which hands control back to us at the `\n`.
bool tree_sitter_oak_external_scanner_scan(void *payload, TSLexer *lexer, const bool *valid_symbols) {
  (void)payload;
  if (!valid_symbols[NEWLINE]) return false;
  while (lexer->lookahead == ' ' || lexer->lookahead == '\t' || lexer->lookahead == '\r' ||
         lexer->lookahead == '\f' || lexer->lookahead == '\v') {
    lexer->advance(lexer, true);
  }
  if (lexer->lookahead == '\n') {
    lexer->advance(lexer, false);
    lexer->mark_end(lexer);
    lexer->result_symbol = NEWLINE;
    return true;
  }
  return false;
}
