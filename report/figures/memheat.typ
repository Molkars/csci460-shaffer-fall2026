// Heat map of physical memory over a run of the OS, from memtrace.json
// (report/memtrace). One row per 4 KiB frame that was touched, grouped by owner
// and kind; one column per time window on a log axis. A cell's colour is the
// region's hue, deeper the more accesses per instruction the frame received.

#let kinds = (
  ("text", rgb("#2f6fe4"), [text]),
  ("const", rgb("#9b3fb5"), [embedded images]),
  ("data", rgb("#e0782a"), [data]),
  ("bss", rgb("#c99a06"), [bss]),
  ("stack", rgb("#2f9a4a"), [stack]),
  ("page tables", rgb("#5f6b76"), [page tables]),
  ("kernel alloc", rgb("#138a94"), [dirs, tables, PCBs]),
  ("ports", rgb("#d23f3f"), [device ports]),
)
#let owners = ("kernel", "shell", "gol")

#let memheat(path: "memtrace.json", width: 453pt, gutter: 92pt, row: 3pt, min-group: 7pt) = {
  let d = json(path)
  let edges = d.edges
  let bins = edges.len() - 1
  let cw = (width - gutter) / bins

  // accesses per instruction, mapped to 0..1 on a log scale (1e-5 .. 1)
  let level(count, t) = {
    if count == 0 { return none }
    let rate = count / calc.max(1, edges.at(t + 1) - edges.at(t))
    calc.clamp((calc.log(rate) + 5) / 5, 0.04, 1)
  }
  let shade(hue, v) = if v == none { hue.lighten(93%) } else {
    color.mix((hue.darken(25%), v * 100%), (hue.lighten(80%), (1 - v) * 100%))
  }

  // groups of rows: (owner, kind, frames)
  let groups = ()
  for o in owners {
    for (k, ..) in kinds {
      let fs = d.frames.filter(f => f.owner == o and f.kind == k)
      if fs.len() > 0 { groups.push((o, k, fs)) }
    }
  }

  let gap = 2pt
  let owner-gap = 5pt
  let y = 0pt
  let body = ()
  let owner-spans = (:)
  let prev-owner = none
  for (o, k, fs) in groups {
    if prev-owner != none and prev-owner != o { y += owner-gap - gap }
    let (_, hue, name) = kinds.find(x => x.at(0) == k)
    let gh = calc.max(fs.len() * row, min-group)
    let rh = gh / fs.len()
    let span = owner-spans.at(o, default: (y, y))
    owner-spans.insert(o, (span.at(0), y + gh))
    body.push(place(top + left, dx: 30pt, dy: y,
      box(width: gutter - 33pt, height: gh, align(right + horizon,
        text(size: 6.5pt, fill: hue.darken(20%), name)))))
    for (i, f) in fs.enumerate() {
      for t in range(bins) {
        body.push(place(top + left, dx: gutter + t * cw, dy: y + i * rh,
          rect(width: cw + 0.05pt, height: rh + 0.05pt, stroke: none,
            fill: shade(hue, level(f.counts.at(t), t)))))
      }
    }
    y += gh + gap
    prev-owner = o
  }
  let H = y - gap

  // owner brackets
  for (o, (a, b)) in owner-spans {
    body.push(place(top + left, dx: 26pt, dy: a,
      line(start: (0pt, 0pt), end: (0pt, b - a), stroke: 0.6pt + luma(60))))
    body.push(place(top + left, dx: 0pt, dy: a, box(width: 23pt, height: b - a,
      align(right + horizon, text(size: 7pt, weight: "bold", o)))))
  }

  // log time axis: x position of instruction n
  let first = edges.at(1)
  let last = edges.at(bins)
  let xpos(n) = gutter + cw * (1 + (bins - 1) * calc.ln(n / first) / calc.ln(last / first))
  let ticks = ((1e3, [10#super[3]]), (1e4, [10#super[4]]), (1e5, [10#super[5]]),
    (1e6, [10#super[6]]), (1e7, [10#super[7]]))
  for (n, lab) in ticks {
    let x = xpos(n)
    body.push(place(top + left, dx: x, dy: H, line(start: (0pt, 0pt), end: (0pt, 3pt), stroke: 0.5pt)))
    body.push(place(top + left, dx: x - 15pt, dy: H + 4pt,
      box(width: 30pt, align(center, text(size: 6.5pt, lab)))))
  }
  body.push(place(top + left, dx: gutter, dy: H,
    line(start: (0pt, 0pt), end: (width - gutter, 0pt), stroke: 0.5pt)))
  body.push(place(top + left, dx: gutter, dy: H + 14pt, box(width: width - gutter,
    align(center, text(size: 6.5pt, fill: luma(95))[instructions executed (log scale)]))))

  // the first instruction run in user mode
  if d.first_user != none {
    let x = xpos(d.first_user)
    body.push(place(top + left, dx: x, dy: -2pt, line(start: (0pt, 0pt), end: (0pt, H + 2pt),
      stroke: (paint: luma(40), thickness: 0.5pt, dash: "dashed"))))
    body.push(place(top + left, dx: x - 102pt, dy: -9pt, box(width: 100pt,
      align(right, text(size: 6pt, fill: luma(40))[first user instruction]))))
  }

  // intensity key
  let kx = width - 92pt
  body.push(place(top + left, dx: kx, dy: H + 13pt, text(size: 6pt, fill: luma(95))[fewer]))
  for i in range(10) {
    body.push(place(top + left, dx: kx + 18pt + i * 5pt, dy: H + 14pt,
      rect(width: 5pt, height: 5pt, stroke: none, fill: shade(luma(60), (i + 1) / 10))))
  }
  body.push(place(top + left, dx: kx + 70pt, dy: H + 13pt, text(size: 6pt, fill: luma(95))[more]))

  box(width: width, height: H + 22pt, inset: (top: 10pt), box(width: width, height: H + 22pt, body.join()))
}
