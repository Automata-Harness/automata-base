; grammar: tree-sitter-glsl 0.2.0 abi=14
;
; GLSL: definitions, containers, imports, calls and mentions.
;
; See `rust.scm` for the capture vocabulary. A shader's globals are the
; interesting symbols: a `declaration` at file scope is a uniform, an input, an
; output or a constant, and the extractor keeps those and drops the locals
; inside a function body.

; --- definitions

(function_definition declarator: (function_declarator declarator: (identifier) @name)) @definition.function
(struct_specifier name: (_) @name) @definition.class
(enum_specifier name: (_) @name) @definition.enum
(declaration type: (_) declarator: (identifier) @name) @definition.variable
(declaration type: (_) declarator: (init_declarator declarator: (_) @name)) @definition.variable
(field_declaration declarator: (field_identifier) @name) @definition.field
(preproc_def name: (_) @name) @definition.macro
(preproc_function_def name: (_) @name) @definition.macro

; --- imports

(preproc_include path: (_) @import)

; --- calls

(call_expression function: (_) @reference.call)

; --- mentions

(type_identifier) @reference.mention
