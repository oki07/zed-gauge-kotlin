; Each token kind of a Gauge concept file has its own capture, named as in
; specifications where the token is the same. The first part of a name is
; the theme colour it takes (Zed colours a capture by its longest leading
; part that the theme names); the rest names the token, so a theme override
; can colour that token alone.

; The heading takes the colour of a specification heading; its parameters
; are coloured as parameters.
(concept_heading) @title.concept

; A heading Gauge skips: a scenario heading, or a concept heading before the
; first step of the concept above it.
(ignored_heading) @title

; A comment is named after Gauge rather than the token: a theme override
; for `comment` would recolour the comments of every language.
(comment) @comment.gauge

; A table that belongs to no step, which Gauge drops.
[
  (ignored_table_header)
  (ignored_table_row)
] @comment.gauge

(step_marker) @punctuation.list_marker.step

(step_text) @text.step

(static_parameter) @string.parameter

(docstring) @string.parameter

(dynamic_parameter) @constant.parameter

(table_header
  (table_cell) @constant.table_header)

(table_header
  (table_parameter) @constant.table_header)

(table_row
  (table_cell) @string.table_cell)

(table_row
  (table_parameter) @constant.parameter)

(table_header
  [
    "|"
    (table_separator)
  ] @punctuation.table_border)

(table_row
  [
    "|"
    (table_separator)
  ] @punctuation.table_border)
