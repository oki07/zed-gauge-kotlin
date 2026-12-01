; The concepts of a file, for the outline, the breadcrumbs and the symbol
; search of a file. An entry reads as its heading is written: its `#` (Zed's
; Markdown outline keeps a heading's marker too), then its text with its
; parameters. An underlined heading has no marker. A concept's entry spans
; its steps.

(concept
  (concept_heading
    (heading_marker)? @context
    [
      (heading_text)
      (static_parameter)
      (dynamic_parameter)
    ]+ @name)) @item
