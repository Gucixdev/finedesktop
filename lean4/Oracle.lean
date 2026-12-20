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

/-- The lines of the Rust test `oracle_kbd` (kbd.rs): `kbd n cur next prev`, `num n i idx`. -/
def kbd (out : IO.FS.Stream) : IO Unit := do
  for n in [1:7] do
    for cur in [0:n] do
      out.putStr s!"kbd {n} {cur} {kbdNext cur n} {kbdPrev cur n}\n"
    for i in [0:n + 3] do
      let r := match kbdNum i n with
        | some v => toString v
        | none => "-"
      out.putStr s!"num {n} {i} {r}\n"

/-- The lines of the Rust test `oracle_hist` (clip.rs). -/
def hist (out : IO.FS.Stream) : IO Unit := do
  for max in [0:5] do
    let mut h : List String := []
    for t in ["a", "b", "a", "c", "", "b", "d", "a", "e", "e", "b"] do
      h := pushHist h t max
      out.putStr s!"hist {max} [{t}] -> {",".intercalate h}\n"

/-- The lines of the Rust test `oracle_night` (gamma.rs): the fraction in millionths, rounded half up. -/
def nightLines (out : IO.FS.Stream) : IO Unit := do
  for (start, fin, fade) in [(1320, 360, 60), (0, 720, 0), (600, 600, 30), (60, 120, 100), (1380, 60, 10), (1500, 1450, 15)] do
    for now in (List.range 1440).filter (· % 7 == 0) ++ [0, 1439, 1440, 2879] do
      let (a, b) := night now start fin fade
      out.putStr s!"night {start} {fin} {fade} {now} -> {(2 * a * 1000000 + b) / (2 * b)}\n"

/-- The lines of the Rust test `oracle_size` (cursor.rs). -/
def sizeLines (out : IO.FS.Stream) : IO Unit := do
  for c in ([-5, 0, 1, 7, 8, 24, 100, 256, 257, 1000] : List Int) do
    for (label, e) in ([("unset", none), ("abc", none), ("7", some 7), ("8", some 8), ("24", some 24), ("256", some 256),
        ("257", some 257), ("-3", none)] : List (String × Option Int)) do
      out.putStr s!"size {c} {label} -> {pickSize c e}\n"

def main (args : List String) : IO Unit := do
  let out ← IO.getStdout
  if args == ["pace"] then return (← pace out)
  if args == ["columns"] then return (← columns out)
  if args == ["kbd"] then return (← kbd out)
  if args == ["hist"] then return (← hist out)
  if args == ["night"] then return (← nightLines out)
  if args == ["size"] then return (← sizeLines out)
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
