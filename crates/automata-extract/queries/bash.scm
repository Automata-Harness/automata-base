; grammar: tree-sitter-bash 0.25.1 abi=15
;
; Bash: definitions, containers, imports, calls and mentions.
;
; See `rust.scm` for the capture vocabulary. A shell script has no import
; statement: it sources a file, which is a command. The predicate below is the
; one place a query carries language semantics rather than structure, because
; `source` is an ordinary word to the grammar.
;
; Variables are captured wherever they are assigned; the extractor keeps the
; file-scope ones and drops the ones inside a function.

; --- definitions

(function_definition name: (_) @name) @definition.function
(variable_assignment name: (_) @name) @definition.variable

; --- imports

((command name: (command_name) @_source argument: (_) @import)
 (#eq? @_source "source"))

; --- calls

(command name: (command_name (word) @reference.call))
