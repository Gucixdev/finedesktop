import Finedesktop
open Finedesktop

/-- The same grids as the `oracle_grid` test in src/components/deskproc.rs, answered by the model. -/
def hs : List Int := [-5, 0, 10, 50, 100, 101, 111, 112, 199, 200, 600, 1080]
def tops : List Int := [0, 24, 40, 100]

def main : IO Unit := do
  let out ← IO.getStdout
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
