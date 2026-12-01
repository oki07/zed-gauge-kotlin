; The delimiters of a parameter, for the matching-bracket highlight.

((static_parameter
  "\"" @open
  "\"" @close)
  (#set! rainbow.exclude))

(dynamic_parameter
  "<" @open
  ">" @close)
