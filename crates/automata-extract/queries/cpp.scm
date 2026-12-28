; grammar: tree-sitter-cpp 0.23.4 abi=14
;
; C++ (and C): definitions, containers, imports, calls and mentions.
;
; See `rust.scm` for the capture vocabulary. Two shapes are worth knowing:
;
; - A method declared inside a class body is a `field_declaration` whose
;   declarator is a `function_declarator`; it is captured as a method, and the
;   class it sits in would make it one anyway.
; - An out-of-line definition (`void Counter::bump()`) carries its class in a
;   `qualified_identifier` scope, which is captured as the qualifier so the
;   qualified name is `Counter::bump` even though the definition is not nested
;   inside the class.

; --- definitions

(function_definition declarator: (function_declarator declarator: (identifier) @name)) @definition.function
(function_definition declarator: (function_declarator declarator: (qualified_identifier scope: (_) @qualifier name: (_) @name))) @definition.function
(declaration declarator: (function_declarator declarator: (identifier) @name)) @definition.function
(class_specifier name: (_) @name) @definition.class
(struct_specifier name: (_) @name) @definition.class
(union_specifier name: (_) @name) @definition.class
(enum_specifier name: (_) @name) @definition.enum
(namespace_definition name: (_) @name) @definition.module
(alias_declaration name: (_) @name) @definition.type
(type_definition declarator: (type_identifier) @name) @definition.type
(preproc_def name: (_) @name) @definition.macro
(preproc_function_def name: (_) @name) @definition.macro
(field_declaration declarator: (field_identifier) @name) @definition.field
(field_declaration declarator: (function_declarator declarator: (field_identifier) @name)) @definition.method
(enumerator name: (_) @name) @definition.constant

; --- imports

(preproc_include path: (_) @import)

; --- calls

(call_expression function: (_) @reference.call)

; --- mentions

(type_identifier) @reference.mention
