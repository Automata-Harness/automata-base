; grammar: tree-sitter-python 0.25.0 abi=15
;
; Python: definitions, containers, imports, calls and mentions.
;
; See `rust.scm` for the capture vocabulary. Python has no doc comments; a
; docstring is the first statement of the body, and the extractor reads it from
; the body rather than through this file.
;
; Every `assignment` is captured, because the grammar does not say where it
; sits; the extractor keeps the module-level ones as constants, the ones in a
; class body as fields, and drops the locals.

; --- definitions

(function_definition name: (_) @name) @definition.function
(class_definition name: (_) @name) @definition.class
(assignment left: (_) @name) @definition.variable
(type_alias_statement left: (_) @name) @definition.type

; --- imports

(import_statement name: (_) @import)
(import_from_statement module_name: (_) @import)

; --- calls

(call function: (_) @reference.call)

; --- mentions

(attribute attribute: (_) @reference.mention)
