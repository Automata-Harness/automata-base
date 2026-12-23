; grammar: tree-sitter-typescript 0.23.2 abi=14
;
; TypeScript: definitions, containers, imports, calls and mentions.
;
; See `rust.scm` for the capture vocabulary. `export` wraps the declaration it
; exports, so it is not a capture of its own: the extractor walks up from a
; declaration to see whether an `export_statement` encloses it, and that is what
; makes the symbol public.
;
; `lexical_declaration` covers `const` and `let`; the extractor reads the
; keyword to decide between a constant and a variable, and keeps only the ones
; at file scope.

; --- definitions

(function_declaration name: (_) @name) @definition.function
(class_declaration name: (_) @name) @definition.class
(abstract_class_declaration name: (_) @name) @definition.class
(interface_declaration name: (_) @name) @definition.trait
(type_alias_declaration name: (_) @name) @definition.type
(enum_declaration name: (_) @name) @definition.enum
(method_definition name: (_) @name) @definition.method
(public_field_definition name: (_) @name) @definition.field
(lexical_declaration (variable_declarator name: (_) @name)) @definition.variable
(variable_declaration (variable_declarator name: (_) @name)) @definition.variable

; --- imports

(import_statement source: (_) @import)
(export_statement source: (_) @import)

; --- calls

(call_expression function: (_) @reference.call)
(new_expression constructor: (_) @reference.call)

; --- mentions

(type_identifier) @reference.mention
