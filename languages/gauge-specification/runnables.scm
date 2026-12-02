; The run button on the specification's heading, in either heading form. A
; second specification heading, which Gauge ignores, gets none. The tag
; joins it to the task in tasks.json.

((specification
  (spec_heading) @run)
  (#set! tag gauge-spec))
