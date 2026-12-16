const test = require('node:test')
const assert = require('node:assert/strict')
const { parse, decode, view, total, density, crop } = require('./model.js')

const save = {
  $screen_name: 'Drafts',
  rune_key: 'save',
  rune_role: 'button',
  rune_x: 0.25,
  rune_y: 0.75,
  rune_width: 400,
  rune_height: 200,
  rune_target_x: 0.5,
  rune_target_y: 0.5,
  rune_target_width: 80,
  rune_target_height: 20,
}
const raw = {
  event: 'rune_heatmap',
  properties: { ...save, $elements: [{ $el_text: 'Private' }], count: 77 },
}

test('projects only geometry and identifiers from SDK batches, JSONL and event exports', () => {
  for (const data of [
    { batch: [raw] },
    [raw],
    { results: [raw] },
    { events: [raw] },
    raw,
    { ...raw, properties: JSON.stringify(raw.properties) },
  ]) {
    const { points, skipped } = decode(parse(JSON.stringify(data)))
    assert.equal(points.length, 1)
    assert.equal(skipped, 0)
    assert.equal(total(points), 1)
    assert.equal(JSON.stringify(points).includes('Private'), false)
  }
  const lines = [
    JSON.stringify(raw),
    'bad',
    JSON.stringify({ ...raw, event: '$screen' }),
    JSON.stringify(raw),
  ].join('\n')
  const result = decode(parse(lines))
  assert.equal(result.skipped, 2)
  assert.equal(total(result.points), 2)
})

test('accepts quoted CSV, including newlines, and PostHog query responses with weighted counts', () => {
  const columns = ['screen', 'rune_x', 'rune_y', 'rune_width', 'rune_height', 'rune_key', 'count']
  const values = ['Notes, "old"', 0, 1, 400, 200, 'Export\nfile', 17]
  const csv = '\ufeff' + columns.join(',') + '\r\n"Notes, ""old""",0,1,400,200,"Export\nfile",17\r\n'
  const response = JSON.stringify({ columns, results: [values] })
  const rows = decode(parse(csv))
  assert.deepEqual(rows, decode(parse(response)))
  assert.equal(rows.points[0].key, values[5])
  assert.equal(rows.points[0].screen, values[0])
  assert.equal(total(rows.points), 17)
  assert.throws(() => parse('broken\n"csv'), /Unclosed/)
})

test('does not convert missing, out-of-bounds or invalid rows into presses at the origin', () => {
  const invalid = [
    { rune_x: '' },
    { rune_x: null },
    { rune_y: -0.1 },
    { rune_y: 1.01 },
    { rune_width: 0 },
    { rune_height: Infinity },
    { count: -1 },
    { count: 0 },
    { count: 1.2 },
  ]
  const rows = invalid.map((p) => ({ ...save, ...p }))
  assert.throws(() => decode(rows), /No valid/)
  assert.equal(decode(rows.concat(save)).skipped, invalid.length)
  assert.equal(view([], {}), null)
})

test('groups by screen, logical window size, scroll, control ID and role', () => {
  const { points } = decode([
    save,
    { ...save, rune_scale: 2 },
    { ...save, rune_role: 'link' },
    { ...save, rune_key: null },
    { ...save, rune_scroll_y: 10 },
    { ...save, rune_width: 800 },
    { ...save, $screen_name: 'Other' },
  ])
  const v = view(points, {})
  assert.equal(v.count, 4)
  assert.equal(v.targets.length, 3)
  assert.equal(v.targets[0].count, 2)
  assert.equal(view(points, { target: v.targets[0].key }).count, 2)
  assert.equal(view(points, { target: v.targets[2].key, local: true }).local, null)
  assert.equal(view(points, { screen: 'Other' }).count, 1)
  assert.equal(view(points, { window: '800 × 200' }).count, 1)
  assert.equal(view(points, { scroll: '0, 10' }).count, 1)
})

test('separates shared windows with the same screen, size and control from each other and legacy rows', () => {
  const { points } = decode([
    { ...save, rune_window: 'main', count: 5 },
    { ...save, rune_window: 'inspector', count: 2 },
    save,
  ])
  const main = view(points, {})
  assert.equal(main.screens.length, 1)
  assert.equal(main.windows.length, 3)
  assert.equal(main.count, 5)
  const inspector = view(points, { window: main.windows[1].key })
  assert.equal(inspector.plotted[0].windowKey, 'inspector')
  assert.equal(inspector.count, 2)
  assert.notEqual(inspector.frame, main.frame)
  assert.equal(view(points, { window: '400 × 200' }).count, 1)
})

test('only crops stable control locations, and separates different control dimensions', () => {
  const rows = [
    save,
    { ...save, rune_x: 0.35, rune_target_x: 1 },
    { ...save, rune_target_width: 60 },
    { ...save, rune_target_y: null },
  ]
  const { points } = decode(rows)
  const opts = { target: points[0].id, local: true }
  const v = view(points, opts)
  assert.equal(v.count, 2)
  assert.equal(v.sizes.length, 2)
  assert.equal(v.plotted[1].x, 1)
  assert.deepEqual(crop(v), [0.15, 0.7, 0.2, 0.1])
  assert.equal(view(points, { ...opts, size: '60 × 20' }).count, 1)
  const moved = decode([...rows, { ...save, rune_x: 0.5 }])
  assert.equal(crop(view(moved.points, opts)), null)
})

test('density is weighted, circular near the peak and includes normalized edges without wrapping', () => {
  const a = { x: 0.5, y: 0.5, count: 1 }
  const { values, peak } = density([a], 71, 41, 8)
  const center = 20 * 71 + 35
  assert.equal(values[center], peak)
  assert.ok(peak > values[center - 4])
  assert.equal(values[center - 4], values[center + 4 * 71])
  assert.deepEqual(density([a, a], 71, 41, 8), density([{ ...a, count: 2 }], 71, 41, 8))
  const corner = density([{ x: 1, y: 1, count: 3 }], 71, 41, 8)
  assert.ok(corner.values.at(-1) > 0)
  assert.equal(corner.values[0], 0)
  assert.equal(corner.values[70], 0)
  assert.equal(corner.values[40 * 71], 0)
})
