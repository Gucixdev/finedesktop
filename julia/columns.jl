# Holds the Rust tile column (engine/src/layout_engine.rs `column`) to the optimum of the whole-pixel split: for every
# height H 1..120 and window count n 1..8, the smallest possible worst distance of an inner edge from its exact
# position H*i/n (devframework's Opt.layout, JuMP + HiGHS) against the same distance of the heights Rust printed.
# usage: julia --project=DEVFRAMEWORK/src/julia columns.jl RUSTFILE
using Opt
worst(hs) = maximum((abs(sum(hs[1:i]) - sum(hs) * i / length(hs)) for i in 1:length(hs)-1); init = 0.0)
bad = 0; exact = 0; total = 0; gap = 0.0
for line in eachline(ARGS[1])
    v = parse.(Int, split(line))
    H, n, hs = v[1], v[2], v[3:end]
    @assert sum(hs) == H && length(hs) == n "heights do not add up: $line"
    E, _ = Opt.layout(H, ones(n))
    err = worst(hs)
    global total += 1
    if err <= E + 1e-9
        global exact += 1
    else
        global bad += 1
        global gap = max(gap, err - E)
        bad <= 5 && println("worse than the optimum: H=$H n=$n rust=$hs worst edge error $(round(err; digits=4)) optimum $(round(E; digits=4))")
    end
end
println("columns: $total cases, $exact optimal, $bad worse than the optimum (largest excess $(round(gap; digits=4)) px)")
exit(bad == 0 ? 0 : 1)
