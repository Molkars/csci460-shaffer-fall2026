// Paging and trap diagrams, drawn in Typst so they share the report's fonts.
// Each figure is a fixed-size canvas sized to the A4 text width (~453pt).

#let ink = luma(25)
#let muted = luma(95)
#let rule = luma(140)
#let shade = luma(228)

#let mono(body) = text(font: "DejaVu Sans Mono", size: 0.85em, body)
#let small(body) = text(size: 7pt, fill: muted, body)
#let heading(body) = text(size: 8pt, weight: "bold", body)

// ---- drawing helpers -------------------------------------------------------

#let canvas(w, h, body) = box(width: w, height: h, body)

#let node(x, y, w, h, body, fill: white, stroke: 0.5pt + rule, inset: 3pt, align-to: center + horizon) = place(
  top + left, dx: x, dy: y,
  box(width: w, height: h, fill: fill, stroke: stroke, inset: inset, align(align-to, body)),
)

#let label(x, y, body, w: auto, anchor: left) = place(top + left, dx: x, dy: y,
  box(width: w, align(anchor, body)))

#let arrow(x1, y1, x2, y2, dash: none, head: true) = {
  place(top + left, line(start: (x1, y1), end: (x2, y2),
    stroke: (paint: ink, thickness: 0.6pt, dash: dash)))
  if head {
    let a = calc.atan2((x2 - x1) / 1pt, (y2 - y1) / 1pt)
    let (l, wd) = (4.5pt, 2.2pt)
    let bx = x2 - l * calc.cos(a)
    let by = y2 - l * calc.sin(a)
    let px = -calc.sin(a) * wd
    let py = calc.cos(a) * wd
    place(top + left, polygon(fill: ink, stroke: none,
      (x2, y2), (bx + px, by + py), (bx - px, by - py)))
  }
}

// Polyline through points; arrowhead on the last segment.
#let route(..pts, dash: none) = {
  let p = pts.pos()
  for i in range(p.len() - 2) {
    place(top + left, line(start: p.at(i), end: p.at(i + 1),
      stroke: (paint: ink, thickness: 0.6pt, dash: dash)))
  }
  let (a, b) = (p.at(-2), p.at(-1))
  arrow(a.at(0), a.at(1), b.at(0), b.at(1), dash: dash)
}

// ---- address and entry formats ---------------------------------------------

// One 32-bit word drawn on a shared bit scale, so fields line up between rows.
#let bitrow(y, fields, w: 453pt, h: 24pt) = {
  let unit = w / 32
  for (hi, lo, name, fill, sub) in fields {
    let x = unit * (31 - hi)
    let fw = unit * (hi - lo + 1)
    node(x, y, fw, h, fill: fill, stroke: 0.6pt + ink, inset: 1pt,
      stack(spacing: 2pt, text(size: 7.5pt, name), if sub != none { small(sub) }))
    if hi == lo {
      label(x, y - 9pt, w: fw, anchor: center, small(str(hi)))
    } else {
      label(x + 1.5pt, y - 9pt, small(str(hi)))
      label(x, y - 9pt, w: fw - 1.5pt, anchor: right, small(str(lo)))
    }
  }
}

#let address-and-pte = {
  let W = 453pt
  let split = W / 32 * 20 // the bit 12 boundary
  let bx = split * 0.6
  let ox = split + (W - split) / 2
  canvas(W, 170pt, {
    label(0pt, 0pt, heading[Virtual address #h(0.4em) #text(weight: "regular")[#mono[0x00403024]]])
    bitrow(22pt, (
      (31, 22, [Directory index], white, [10 bits · #mono[1]]),
      (21, 12, [Table index], white, [10 bits · #mono[3]]),
      (11, 0, [Page offset], white, [12 bits · #mono[0x024]]),
    ))

    label(0pt, 56pt, heading[Physical address #h(0.4em) #text(weight: "regular")[#mono[0x00009000] + #mono[0x024] = #mono[0x00009024]]])
    bitrow(78pt, (
      (31, 12, [Frame base], shade, [#mono[0x00009], from the page-table entry]),
      (11, 0, [Page offset], white, [#mono[0x024]]),
    ))
    arrow(ox, 47pt, ox, 76pt, dash: "dashed")
    label(0pt, 52pt, w: ox - 4pt, anchor: right, small[copied unchanged])

    label(0pt, 112pt, heading[Page-table / directory entry #h(0.4em) #text(weight: "regular")[#mono[MemPageEntry]]])
    bitrow(134pt, (
      (31, 12, [Physical frame base], shade, [20 bits · #mono[0x00009]]),
      (11, 5, [unused], white, none),
      (4, 4, [Z], white, none),
      (3, 3, [S], white, none),
      (2, 2, [U], white, none),
      (1, 1, [W], white, none),
      (0, 0, [P], white, none),
    ))
    arrow(bx, 124pt, bx, 104pt, dash: "dashed")

    label(0pt, 162pt, w: W, small[
      *P* present, *W* writable, *U* user-accessible: checked by the emulator. #h(0.6em)
      *S* swapped, *Z* zero page: kernel markers on a non-present user page.
    ])
  })
}

// ---- page-table structure --------------------------------------------------

// Entry kinds: supervisor-only (shaded), user-accessible (white), and
// not present (dashed outline).
#let entry-style(kind) = if kind == "sup" {
  (fill: shade, stroke: 0.5pt + rule)
} else if kind == "user" {
  (fill: white, stroke: 0.5pt + rule)
} else {
  (fill: white, stroke: (paint: rule, thickness: 0.5pt, dash: "dashed"))
}

#let slots(x, y, w, sh, rows) = {
  for (i, (body, kind)) in rows.enumerate() {
    let st = entry-style(kind)
    node(x, y + sh * i, w, sh, fill: st.fill, stroke: st.stroke, inset: 1pt,
      text(size: 7pt, fill: if kind == "np" { muted } else { ink }, body))
  }
}

#let page-table-structure = {
  let W = 453pt
  let sh = 12pt
  let (dx, dw) = (0pt, 100pt)   // directories
  let (tx, tw) = (150pt, 100pt) // page tables
  let (fx, fw) = (320pt, 133pt) // physical frames

  canvas(W, 193pt, {
    label(dx, 0pt, heading[Page directories])
    label(tx, 0pt, heading[Page tables])
    label(fx, 0pt, heading[Physical memory])

    // kernel directory
    let ky = 26pt
    label(dx, ky - 10pt, small[#mono[PAGE_DIR_TABLE] (kernel)])
    slots(dx, ky, dw, sh, (
      ([0 → table 0], "sup"),
      ([⋮], "sup"),
      ([$N-1$ → table $N-1$], "sup"),
      ([not present], "np"),
    ))

    // process directory
    let py = 94pt
    label(dx, py - 10pt, small[process directory (#mono[cdir])])
    slots(dx, py, dw, sh, (
      ([0 … $N-1$ copied], "sup"),
      ([not present], "np"),
      ([256 #mono[0x40000000]], "user"),
      ([not present], "np"),
      ([511 #mono[0x7FFFF000]], "user"),
      ([not present], "np"),
    ))

    // kernel tables, shared
    label(tx, ky - 10pt, small[#mono[KERNEL_TABLES], shared])
    slots(tx, ky, tw, sh, (
      ([0: not present], "np"),
      ([1 → frame 1], "sup"),
      ([$i$ → frame $i$], "sup"),
      ([⋮], "sup"),
    ))

    // private user tables
    let uty = 112pt
    label(tx, uty - 10pt, small[private, per process])
    slots(tx, uty, tw, sh, (
      ([code / data pages], "user"),
      ([.bss: #mono[PTE_ZERO]], "np"),
    ))
    let sty = py + sh * 4
    slots(tx, sty, tw, sh, (([stack page], "user"),))

    // physical memory
    let mem = (
      ([frame 0 · unmapped], "np", 1),
      ([kernel code · read-only], "sup", 1.5),
      ([kernel data · writable], "sup", 1.5),
      ([page tables from #mono[IMAGE_END]], "sup", 1.5),
      ([kernel-allocated frames], "sup", 1.5),
      ([user frames], "user", 2.5),
      ([free · evicted pages go to swap], "user", 1.5),
      ([last frame · device ports], "sup", 1),
    )
    let y = 16pt
    let tops = ()
    for (body, kind, k) in mem {
      let st = entry-style(kind)
      node(fx, y, fw, sh * k, fill: st.fill, stroke: st.stroke, inset: 1pt,
        text(size: 7pt, fill: if kind == "np" { muted } else { ink }, body))
      tops.push(y)
      y += sh * k
    }

    // directories → tables
    route((dx + dw, ky + sh * 0.5), (tx, ky + sh * 1.5))
    route((dx + dw, py + sh * 0.5), (dx + dw + 22pt, py + sh * 0.5),
      (dx + dw + 22pt, ky + sh * 3.5), (tx, ky + sh * 3.5), dash: "dashed")
    route((dx + dw, py + sh * 2.5), (tx, uty + sh * 0.5))
    route((dx + dw, py + sh * 4.5), (tx, sty + sh * 0.5))

    // tables → frames
    route((tx + tw, ky + sh * 1.5), (fx, tops.at(1) + sh * 0.75))
    route((tx + tw, ky + sh * 2.5), (fx, tops.at(2) + sh * 0.75))
    route((tx + tw, uty + sh * 0.5), (fx, tops.at(5) + sh * 0.8))
    route((tx + tw, sty + sh * 0.5), (fx, tops.at(5) + sh * 1.8))

    // key
    let ly = 184pt
    let key(x, kind, body) = {
      let st = entry-style(kind)
      node(x, ly, 12pt, 8pt, fill: st.fill, stroke: st.stroke, inset: 0pt, [])
      label(x + 16pt, ly, small(body))
    }
    key(0pt, "sup", [supervisor only (U = 0)])
    key(120pt, "user", [user-accessible (U = 1)])
    key(240pt, "np", [not present → page fault])
    arrow(350pt, ly + 4pt, 368pt, ly + 4pt, dash: "dashed")
    label(372pt, ly, small[copied entries])
  })
}

// ---- trap path -------------------------------------------------------------

#let trap-path = {
  let W = 453pt
  let lanes = (user: (0pt, 112pt), cpu: (126pt, 150pt), kern: (290pt, 163pt))
  let H = 158pt

  canvas(W, H, {
    for (key, title) in (
      ("user", [User process (CPR 2)]),
      ("cpu", [CPU / emulator]),
      ("kern", [Kernel (CPR 1)]),
    ) {
      let (x, w) = lanes.at(key)
      label(x, 0pt, w: w, anchor: center, heading(title))
      place(top + left, line(start: (x, 12pt), end: (x + w, 12pt), stroke: 0.6pt + ink))
    }
    // lane dividers
    for x in (119pt, 283pt) {
      place(top + left, line(start: (x, 0pt), end: (x, H),
        stroke: (paint: rule, thickness: 0.4pt, dash: "dotted")))
    }

    let step(n, key, y, hh, title, body) = {
      let (x, w) = lanes.at(key)
      node(x, y, w, hh, stroke: 0.6pt + ink, inset: (x: 4pt, y: 3pt), align-to: left + top,
        stack(spacing: 2.5pt,
          text(size: 7.5pt, weight: "bold")[#n. #title],
          text(size: 7pt, body)))
    }

    step("1", "user", 20pt, 24pt, [Trap], [#mono[syscall], fault, or timer tick])

    step("2", "cpu", 20pt, 40pt, [`raise_interrupt`], [
      #mono[EPC] ← #mono[PC] (+2 for syscall), #mono[EPR] ← #mono[CPR] \
      #mono[CR] ← cause, #mono[CX] ← fault address \
      interrupts off, #mono[PC] ← #mono[CVT[CR]], #mono[CPR] ← 1])

    step("3", "kern", 20pt, 32pt, [`enter!`], [
      flags, #mono[d0]–#mono[d4], #mono[sp], #mono[fp], #mono[EPC], #mono[cdir],
      #mono[EPR] → #mono[\*CURRENT_CTX], then switch to #mono[KERNEL_STACK]])

    step("4", "kern", 60pt, 50pt, [`dispatch_interrupt` on #mono[CR]], [
      #mono[0] page fault → `page_in` or kill \
      #mono[1], #mono[8] fault → kill process \
      #mono[16] syscall → #mono[SYSCALL_TABLE[d0]] \
      #mono[17] timer → `schedule()`])

    step("5", "kern", 118pt, 32pt, [`exit!`], [
      reload from #mono[\*CURRENT_CTX], which `schedule()` may have pointed at another PCB])

    step("6", "cpu", 122pt, 24pt, [`iret`], [
      #mono[CPR] ← #mono[EPR], interrupts on, #mono[PC] ← #mono[EPC]])

    step("7", "user", 128pt, 30pt, [Resume], [
      same process after the trap, or the next ready one])

    let (ux, uw) = lanes.user
    let (cx, cw) = lanes.cpu
    let (kx, kw) = lanes.kern
    arrow(ux + uw, 32pt, cx, 32pt)
    arrow(cx + cw, 36pt, kx, 36pt)
    arrow(kx + kw / 2, 52pt, kx + kw / 2, 60pt)
    arrow(kx + kw / 2, 110pt, kx + kw / 2, 118pt)
    arrow(kx, 134pt, cx + cw, 134pt)
    arrow(cx, 140pt, ux + uw, 140pt)
  })
}
