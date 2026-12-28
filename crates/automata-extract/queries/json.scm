; grammar: tree-sitter-json 0.24.8 abi=14
;
; JSON: definitions.
;
; See `rust.scm` for the capture vocabulary. A JSON document has no functions,
; no calls and no imports: every symbol is a key, and the nesting of the pairs
; is the nesting of the symbols, which is why no scope is captured. A key's
; qualified name is its path from the root, so `scripts.build` is one symbol.

(pair key: (string (string_content) @name)) @definition.field
