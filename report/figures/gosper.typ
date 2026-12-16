// Conway's Life from the Gosper gun seed in os/gol.oak, on its 64 × 32 torus.
// Simulated here so the picture matches what the program draws.

#let W = 64
#let H = 32

// put(x, y) cells from `gun` in os/gol.oak; the gun's corner is at (2, 2).
#let seed = (
  (24, 0), (22, 1), (24, 1), (12, 2), (13, 2), (20, 2), (21, 2), (34, 2),
  (35, 2), (11, 3), (15, 3), (20, 3), (21, 3), (34, 3), (35, 3), (0, 4),
  (1, 4), (10, 4), (16, 4), (20, 4), (21, 4), (0, 5), (1, 5), (10, 5),
  (14, 5), (16, 5), (17, 5), (22, 5), (24, 5), (10, 6), (16, 6), (24, 6),
  (11, 7), (15, 7), (12, 8), (13, 8),
)

// One generation over the live cells only, keyed "x,y" in a dictionary.
#let key(x, y) = str(x) + "," + str(y)
#let step(live) = {
  let counts = (:)
  for (_, (x, y)) in live {
    for dy in (H - 1, 0, 1) {
      for dx in (W - 1, 0, 1) {
        if dx != 0 or dy != 0 {
          let (nx, ny) = (calc.rem(x + dx, W), calc.rem(y + dy, H))
          let k = key(nx, ny)
          let c = counts.at(k, default: (0, nx, ny))
          counts.insert(k, (c.at(0) + 1, nx, ny))
        }
      }
    }
  }
  let next = (:)
  for (k, (n, x, y)) in counts {
    if n == 3 or (n == 2 and k in live) { next.insert(k, (x, y)) }
  }
  next
}

// Live cells for generations 0 ..= gen.
#let history(gen) = {
  let live = (:)
  for (x, y) in seed { live.insert(key(x + 2, y + 2), (x + 2, y + 2)) }
  let out = (live,)
  for _ in range(gen) {
    live = step(live)
    out.push(live)
  }
  out
}

// The board at `gen`, with cells alive in the previous `trail` generations
// shaded lighter the older they are.
#let gosper(gen: 90, trail: 12, trail-from: 11, cell: 6pt, gap: 0.6pt) = {
  let hist = history(gen)
  // how many generations ago a cell was last alive (0 = now); trails are
  // drawn only below the gun (rows from `trail-from`), behind the gliders
  let age = (:)
  for k in range(trail, -1, step: -1) {
    for (c, (x, y)) in hist.at(gen - k) {
      if k == 0 or y >= trail-from { age.insert(c, k) }
    }
  }
  let pitch = cell + gap
  box(
    width: W * pitch + gap, height: H * pitch + gap,
    fill: luma(250), stroke: 0.5pt + luma(150),
    {
      for y in range(H) {
        for x in range(W) {
          let a = age.at(key(x, y), default: none)
          let fill = if a == 0 { luma(25) } else if a != none {
            luma(int(165 + 70 * a / trail))
          } else { luma(240) }
          place(top + left, dx: gap + x * pitch, dy: gap + y * pitch,
            rect(width: cell, height: cell, fill: fill, stroke: none))
        }
      }
    },
  )
}
