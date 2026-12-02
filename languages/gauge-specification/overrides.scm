; The scopes that config.toml's bracket pairs are off in. Gauge reads a
; quote or an angle bracket as a parameter's delimiter only in a step, so
; every other line is a scope here. A line is captured inclusive, so that a
; caret at its first column, or at the end of a file without a final
; newline, is on it. Only lines are captured: Zed looks for scopes in a
; window around the caret, which a whole scenario or table can outgrow.

(comment) @comment.inclusive

[
  (blank_line)
  (spec_heading)
  (scenario_heading)
  (ignored_heading)
  (tags)
  (ignored_tags)
  (external_table)
  (teardown_marker)
  (table_header)
  (table_row)
  (ignored_table_header)
  (docstring)
] @text.inclusive

; In a step's closed static parameter a quote is text, and an angle bracket
; still pairs for a value such as "<b>". An unclosed one is no scope, so
; that a quote typed at its end is read as its closing quote. config.toml
; also makes a space part of the word that completion filters by here.
(step
  (static_parameter
    "\""
    "\"") @string)

(ignored_step
  (static_parameter
    "\""
    "\"") @string)

; In a step's parameter neither a quote nor an angle bracket pairs, and
; config.toml makes a space part of the word that completion filters by.
(step
  (dynamic_parameter) @parameter)

(ignored_step
  (dynamic_parameter) @parameter)
