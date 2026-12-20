import Finedesktop
open Finedesktop

/-- The same grids as the `oracle_grid` test in src/components/deskproc.rs, answered by the model. -/
def hs : List Int := [-5, 0, 10, 50, 100, 101, 111, 112, 199, 200, 600, 1080]
def tops : List Int := [0, 24, 40, 100]

/-- The same lines as engine/examples/column_cells.rs: `H n h1 .. hn`, the parts `cut` makes of a column. -/
def columns (out : IO.FS.Stream) : IO Unit := do
  for h in [1:121] do
    for n in [1:min h 8 + 1] do
      let hs := (List.range n).map fun i => cut h n (i + 1) - cut h n i
      out.putStr s!"{h} {n} {" ".intercalate (hs.map toString)}\n"

/-- The lines of the Rust test `oracle_pace` in compositor_drm.rs: `cap since -> wait idle`, all in µs. -/
def pace (out : IO.FS.Stream) : IO Unit := do
  for cap in [-5, 0, 1, 2, 24, 30, 59, 60, 62, 63, 75, 120, 144, 240, 999, 1000000, 1000001, 5000000] do
    for since in [0, 1, 999, 4166, 8333, 10000, 16000, 16666, 16667, 33333, 33334, 500000, 999999, 1000000, 2000000] do
      out.putStr s!"{cap} {since} -> {paceWait cap since} {idlePoll cap}\n"

/-- The lines of the Rust test `oracle_idle_wait`: `cap quiet -> wait` in µs. -/
def idle (out : IO.FS.Stream) : IO Unit := do
  for cap in [-5, 0, 1, 2, 24, 30, 59, 60, 62, 63, 75, 120, 144, 240, 999, 1000000, 1000001, 5000000] do
    for quiet in [0, 1, 29, 30, 31, 100, 1000000] do
      out.putStr s!"{cap} {quiet} -> {idleWait cap quiet}\n"

def main (args : List String) : IO Unit := do
  let out ← IO.getStdout
  if args == ["pace"] then return (← pace out)
  if args == ["idle"] then return (← idle out)
  if args == ["columns"] then return (← columns out)
  for h in hs do
    for top in tops do
      for n in [0:41] do
        let c := cellAt n h top
        out.putStr s!"cell {h} {top} {n} -> {c.1} {c.2}\n"
      for count in [0, 1, 5, 13] do
        for xi in [0:25] do
          for yi in [0:23] do
            let x : Int := xi * 13
            let y : Int := yi * 31
            let r := match itemAt count h top x y with
              | some n => toString n
              | none => "-"
            out.putStr s!"hit {h} {top} {count} {x} {y} -> {r}\n"
