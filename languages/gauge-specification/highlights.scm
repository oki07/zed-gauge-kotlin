; Each token kind of a Gauge specification has its own capture. The first
; part of a name is the theme colour it takes (Zed colours a capture by its
; longest leading part that the theme names); the rest names the token, so
; a theme override can colour that token alone.

(spec_heading) @title.specification

(scenario_heading) @title.scenario

; A heading Gauge ignores: a second specification heading, or a scenario
; heading before the specification heading.
(ignored_heading) @title

(teardown_marker) @title.teardown

; A comment is named after Gauge rather than the token: a theme override
; for `comment` would recolour the comments of every language.
(comment) @comment.gauge

(ignored_table_header) @comment.gauge

(step_marker) @punctuation.list_marker.step

(step_text) @text.step

(static_parameter) @string.parameter

(docstring) @string.parameter

(dynamic_parameter) @constant.parameter

[
  (tags)
  (ignored_tags)
] @attribute.tags

(external_table) @attribute.external_table

; Table rows Gauge reads as comments are `comment` nodes and keep the
; comment colour: only rows of a table are matched here.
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
