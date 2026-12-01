; The specification and its scenarios, for the outline, the breadcrumbs and
; the symbol search of a file. An entry reads as its heading is written: its
; `#` or `##` (Zed's Markdown outline keeps a heading's marker too), then its
; text. An underlined heading has no marker. A scenario sits under the
; specification, and its entry spans its steps.

(specification
  (spec_heading
    (heading_marker)? @context
    (heading_text) @name)) @item

(scenario
  (scenario_heading
    (heading_marker)? @context
    (heading_text) @name)) @item
