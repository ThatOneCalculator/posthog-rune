// Shared by the offline viewer, the desktop demo and the Node tests.
const Heatmap = (() => {
  'use strict'

  function csv(text) {
    const rows = []
    let row = [],
      field = '',
      quoted = false
    for (let i = 0; i <= text.length; i++) {
      const c = text[i]
      if (quoted) {
        if (c === '"' && text[i + 1] === '"') {
          field += '"'
          i++
        } else if (c === '"') quoted = false
        else field += c
      } else if (c === '"' && !field) quoted = true
      else if (c === ',') {
        row.push(field)
        field = ''
      } else if (c === '\n' || c === '\r' || c === undefined) {
        if (row.length || field) rows.push([...row, field])
        row = []
        field = ''
      } else field += c
    }
    if (quoted) throw Error('Unclosed quote in CSV.')
    return table(
      rows.shift()?.map((s) => s.trim()),
      rows,
    )
  }

  function table(columns, rows) {
    if (!Array.isArray(columns)) throw Error('Expected a header row with column names.')
    return rows.map((row) =>
      Array.isArray(row) && row.length === columns.length
        ? Object.fromEntries(columns.map((key, j) => [key, row[j]]))
        : null,
    )
  }

  function parse(raw) {
    const text = raw.trim()
    if (!text) throw Error('This file is empty.')
    if (!/^[\[{]/.test(text)) return csv(text)
    let data
    try {
      data = JSON.parse(text)
    } catch {
      // Also accept newline-delimited events. Count malformed lines as skipped.
      return text
        .split(/\r?\n/)
        .filter((line) => line.trim())
        .map((line) => {
          try {
            return JSON.parse(line)
          } catch {
            return null
          }
        })
    }
    if (Array.isArray(data)) return data
    if (Array.isArray(data?.results)) {
      return data.columns ? table(data.columns, data.results) : data.results
    }
    if (Array.isArray(data?.batch)) return data.batch
    if (Array.isArray(data?.events)) return data.events
    return [data]
  }

  function number(input) {
    if (typeof input === 'number') return input
    if (typeof input === 'string' && input.trim()) return Number(input)
    return NaN
  }
  function fraction(n) {
    return n >= 0 && n <= 1
  }
  function size(n) {
    return Number.isSafeInteger(n) && n > 0 && n <= 100000
  }
  function name(value) {
    return typeof value === 'string' && value.trim() ? value : ''
  }

  // Keep only the geometry and identifiers used in the visualization.
  function point(event) {
    if (!event || (event.event != null && event.event !== 'rune_heatmap')) return null
    let p = event.properties ?? event
    if (typeof p === 'string') {
      try {
        p = JSON.parse(p)
      } catch {
        return null
      }
    }
    if (!p || typeof p !== 'object') return null
    const x = number(p.rune_x),
      y = number(p.rune_y)
    const w = number(p.rune_width),
      h = number(p.rune_height)
    // A property named "count" on a raw event is unrelated to query weights.
    const count = event.properties == null ? number(p.count ?? 1) : 1
    if (!fraction(x) || !fraction(y) || !size(w) || !size(h) || !Number.isSafeInteger(count) || count < 1)
      return null
    const tx = number(p.rune_target_x),
      ty = number(p.rune_target_y)
    const tw = number(p.rune_target_width),
      th = number(p.rune_target_height)
    const sx = number(p.rune_scroll_x || 0),
      sy = number(p.rune_scroll_y || 0)
    if (!Number.isFinite(sx) || !Number.isFinite(sy)) return null
    const screen = name(p.$screen_name ?? p.screen)
    const windowKey = name(p.rune_window)
    const key = name(p.rune_key),
      role = name(p.rune_role)
    return {
      screen,
      windowKey,
      key,
      role,
      x,
      y,
      w,
      h,
      count,
      sx,
      sy,
      viewport: (windowKey ? windowKey + ' · ' : '') + w + ' × ' + h,
      scroll: sx + ', ' + sy,
      id: JSON.stringify([key, role]),
      local:
        key && fraction(tx) && fraction(ty) && size(tw) && size(th)
          ? { x: tx, y: ty, w: tw, h: th, count, viewport: tw + ' × ' + th }
          : null,
    }
  }

  function decode(rows) {
    const points = rows.map(point).filter(Boolean)
    if (!points.length)
      throw Error('No valid rune_heatmap rows. Check the event name, window dimensions and coordinates.')
    if (!Number.isSafeInteger(total(points))) throw Error('The total press count is too large.')
    return { points, skipped: rows.length - points.length }
  }

  function total(items) {
    return items.reduce((sum, p) => sum + p.count, 0)
  }
  function groups(points, field) {
    const by = new Map()
    for (const p of points) {
      const key = p[field]
      if (!by.has(key)) by.set(key, { key, items: [], count: 0 })
      const group = by.get(key)
      group.items.push(p)
      group.count += p.count
    }
    return Array.from(by.values()).sort((a, b) => b.count - a.count)
  }

  // Normalize by the logical size, never by the device pixel ratio. Don't
  // mix screens, layouts, scroll offsets or different control dimensions.
  function view(points, selection) {
    if (!points.length) return null
    const pick = (options, key) => options.find((o) => o.key === key) ?? options[0]
    const screens = groups(points, 'screen')
    const screen = pick(screens, selection.screen)
    const windows = groups(screen.items, 'viewport')
    const window = pick(windows, selection.window)
    const offsets = groups(window.items, 'scroll')
    const offset = pick(offsets, selection.scroll)
    const targets = groups(offset.items, 'id')
    const target = targets.find((t) => t.key === selection.target)
    const items = target ? target.items : offset.items
    const sizes = target ? groups(target.items.map((p) => p.local).filter(Boolean), 'viewport') : []
    const local = selection.local && sizes.length ? pick(sizes, selection.size) : null
    const plotted = local ? local.items : items
    const { w, h } = plotted[0]
    const frame = [screen.key, window.key, offset.key]
    const scope = local ? [...frame, target.key, local.key] : frame
    return {
      screens,
      screen,
      windows,
      window,
      offsets,
      offset,
      targets,
      target,
      sizes,
      local,
      plotted,
      w,
      h,
      frame: JSON.stringify(frame),
      scope: JSON.stringify(scope),
      count: total(plotted),
    }
  }

  // Infer a crop only if the control stayed put. The SDK rounds coordinates
  // to thousandths, so the implied origins can differ by a logical point.
  function crop(view) {
    if (!view.local) return null
    const { w, h } = view
    const anchors = view.target.items.filter((p) => p.local?.viewport === view.local.key)
    const root = anchors[0]
    function origin(axis, size) {
      const positions = anchors.map((p) => p[axis] * p[size] - p.local[axis] * p.local[size])
      const tolerance = 1 + (root[size] + view[size]) / 1000
      const mid = positions.reduce((acc, n) => acc + n, 0) / positions.length
      if (
        mid < -tolerance ||
        mid + view[size] > root[size] + tolerance ||
        view[size] > root[size] ||
        positions.some((v) => Math.abs(v - mid) > tolerance)
      )
        return null
      return Math.min(root[size] - view[size], Math.max(0, Math.round(mid)))
    }
    const x = origin('x', 'w'),
      y = origin('y', 'h')
    return x === null || y === null ? null : [x / root.w, y / root.h, w / root.w, h / root.h]
  }

  // Five separable box blurs approximate a Gaussian in linear time. Zero-pad
  // outside the frame so presses near an edge don't get mirrored.
  function density(points, width, height, radius) {
    const values = new Float32Array(width * height)
    const tmp = new Float32Array(values.length)
    for (const p of points) {
      const x = Math.min(width - 1, Math.floor(p.x * width))
      const y = Math.min(height - 1, Math.floor(p.y * height))
      values[y * width + x] += p.count
    }
    const r = Math.max(1, Math.round(radius / 4))
    function blur(src, dest, cols, rows) {
      for (let y = 0; y < rows; y++) {
        const base = y * cols
        let sum = 0
        for (let i = 0; i < Math.min(cols, r); i++) sum += src[base + i]
        for (let x = 0; x < cols; x++) {
          if (x + r < cols) sum += src[base + x + r]
          if (x > r) sum -= src[base + x - r - 1]
          // Transpose on write, so both directions read contiguous samples.
          dest[x * rows + y] = sum
        }
      }
    }
    for (let i = 0; i < 5; i++) {
      blur(values, tmp, width, height)
      blur(tmp, values, height, width)
    }
    let peak = 0
    for (const v of values) peak = Math.max(peak, v)
    return { values, peak }
  }

  return { parse, decode, view, total, density, crop }
})()

if (typeof module !== 'undefined') module.exports = Heatmap
