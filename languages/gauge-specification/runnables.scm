; The run buttons, in either heading form. A tag joins a button to its task
; in tasks.json.
;
; Zed's `editor: spawn nearest task` starts the task of the smallest node
; around the caret that has a button on its first line. The specification
; and each scenario are such nodes, from their heading to the end of what
; belongs to them, so the caret in a scenario starts that scenario's task,
; and the caret elsewhere in the file the specification's.

; The specification's heading. A second specification heading, which Gauge
; ignores, gets none.
((specification
  (spec_heading) @run)
  (#set! tag gauge-spec))

; Each scenario's heading. A scenario heading before the specification's,
; which Gauge ignores, is not a scenario and gets none.
((scenario
  (scenario_heading) @run)
  (#set! tag gauge-scenario))
