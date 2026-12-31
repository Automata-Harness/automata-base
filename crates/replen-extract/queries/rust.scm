; grammar: tree-sitter-rust 0.24.2 abi=15
;
; Rust: definitions, containers, imports, calls and mentions.
;
; The capture vocabulary is the extractor's, not tree-sitter's:
;
;   @definition.<kind>  a node that declares a symbol
;   @scope              a node that qualifies the names inside it (an impl
;                       block) without being a symbol of its own
;   @name               the node the symbol is called by
;   @qualifier          an extra name segment between the container and the
;                       symbol, when the declaration spells one out
;   @import             the node holding an imported path
;   @reference.call     a node naming something that is called
;   @reference.mention  a node naming something that is only mentioned
;
; A grammar bump that renames a node kind breaks this file, and a broken query
; is a refused extraction rather than an empty outline.

; --- definitions

(function_item name: (_) @name) @definition.function
(function_signature_item name: (_) @name) @definition.function
(mod_item name: (_) @name) @definition.module
(struct_item name: (_) @name) @definition.class
(union_item name: (_) @name) @definition.class
(enum_item name: (_) @name) @definition.enum
(trait_item name: (_) @name) @definition.trait
(type_item name: (_) @name) @definition.type
(const_item name: (_) @name) @definition.constant
(static_item name: (_) @name) @definition.constant
(macro_definition name: (_) @name) @definition.macro
(field_declaration name: (_) @name) @definition.field
(enum_variant name: (_) @name) @definition.constant
(associated_type name: (_) @name) @definition.type

; --- containers
;
; An `impl` block is not a symbol: it repeats the name of a type that is
; declared elsewhere. It is a scope, so `Counter::new` is qualified by the type
; it implements and nothing is declared twice.

(impl_item type: (_) @name) @scope

; --- imports

(use_declaration argument: (_) @import)
(extern_crate_declaration name: (_) @import)

; --- calls

(call_expression function: (_) @reference.call)
(macro_invocation macro: (_) @reference.call)

; --- mentions

(type_identifier) @reference.mention
(scoped_identifier name: (_) @reference.mention)
