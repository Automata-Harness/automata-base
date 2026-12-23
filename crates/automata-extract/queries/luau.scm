; grammar: tree-sitter-luau 1.2.0 abi=14
;
; Luau: definitions, containers, imports, calls and mentions.
;
; See `rust.scm` for the capture vocabulary. Luau has no import statement: a
; module is a table and `require` is a call, so there is nothing to capture as
; an import here and the call sites carry the dependency instead.
;
; `local function f()` and `local f = 1` are both `variable_declaration`
; children of the chunk; the grammar marks the child field `local_declaration`,
; which is how the extractor tells a local from a global.

; --- definitions

(function_declaration name: (identifier) @name) @definition.function
(function_declaration name: (dot_index_expression table: (_) @qualifier field: (_) @name)) @definition.function
(function_declaration name: (method_index_expression table: (_) @qualifier method: (_) @name)) @definition.function
(type_definition name: (_) @name) @definition.type
(variable_declaration (assignment_statement (variable_list name: (_) @name))) @definition.variable

; --- calls

(function_call name: (_) @reference.call)

; --- mentions

(dot_index_expression field: (_) @reference.mention)
