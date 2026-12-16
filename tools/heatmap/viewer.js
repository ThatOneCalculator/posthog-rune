'use strict'

const $ = (id) => document.getElementById(id)
const fmt = (n) => n.toLocaleString('en-US')
const canvas = $('map'),
  stage = $('stage')
const layer = document.createElement('canvas')
const demoImages = new Map()
const backgrounds = new Map()
const canStream = location.hostname === '127.0.0.1' && new URLSearchParams(location.search).has('live')
let source, dataset, filters, current, paused, lastTotal, frameRequest, toastTimer
let dots = false
const defaults = { radius: 38, pointSize: 5, opacity: 82 }

// Synthetic presses on the three regions of the included Rune demo screenshot.
// Use the same ingestion path as real data, with a reproducible distribution.
function sample() {
  let seed = 41
  function rand() {
    seed = (1664525 * seed + 1013904223) >>> 0
    return seed / 4294967296
  }
  const rows = []
  function cluster(key, role, [left, top, w, h], n, cx, cy, sx, sy) {
    function gaussian() {
      return rand() + rand() + rand() + rand() - 2
    }
    for (let i = 0; i < n; i++) {
      const x = cx + gaussian() * sx,
        y = cy + gaussian() * sy
      if (x < 0 || x > w || y < 0 || y > h) {
        i--
        continue
      }
      rows.push({
        screen: 'Drafts',
        rune_window: 'main',
        rune_key: key,
        rune_role: role,
        rune_width: 440,
        rune_height: 420,
        rune_x: (left + x) / 440,
        rune_y: (top + y) / 420,
        rune_target_x: x / w,
        rune_target_y: y / h,
        rune_target_width: w,
        rune_target_height: h,
      })
    }
  }
  cluster('save', 'button', [40, 250.5, 240, 44], 684, 116, 22, 46, 18)
  cluster('save', 'button', [40, 250.5, 240, 44], 184, 182, 22, 29, 17)
  cluster('Reset counter', 'button', [292, 250.5, 108, 44], 316, 55, 21, 31, 16)
  cluster('summary', 'group', [40, 102.5, 360, 126], 100, 260, 65, 42, 31)
  load('sample', Heatmap.decode(rows), 'Drafts demo · synthetic presses')
}

function load(mode, data, name) {
  source = mode
  dataset = data
  filters = {}
  current = null
  paused = false
  lastTotal = -1
  backgrounds.clear()
  $('filename').textContent = name
  $('source').dataset.mode = mode
  $('source').textContent = { sample: 'Sample data', import: 'Imported', live: 'Live demo' }[mode]
  $('pause').hidden = mode !== 'live'
  $('pause').textContent = 'Pause'
  $('warning').hidden = !data.skipped
  $('warning').textContent = data.skipped
    ? fmt(data.skipped) + ' unrelated or invalid ' + (data.skipped === 1 ? 'row' : 'rows') + ' skipped.'
    : ''
  $('importer').close()
  refresh()
}

function select(id, options, chosen, label = (g) => g.key) {
  const element = $(id)
  element.replaceChildren(...options.map((g) => new Option(label(g), g.key)))
  element.value = chosen ?? ''
}

function targetName(group) {
  const { key, role } = group.items[0]
  return key || (role || 'Control') + ' (no ID)'
}

function ranking(v) {
  const list = $('targets')
  const search = $('search')
  search.hidden = !v || v.targets.length <= 6
  const filter = search.hidden ? '' : search.value.toLowerCase()
  const previous = list.scrollTop
  list.replaceChildren()
  const groups = v?.targets ?? []
  const roles = new Map()
  for (const group of groups) {
    const name = targetName(group)
    roles.set(name, (roles.get(name) ?? 0) + 1)
  }
  // Avoid creating thousands of buttons at once for high-cardinality keys.
  const matches = groups.filter((g) => targetName(g).toLowerCase().includes(filter))
  function add(start) {
    for (const group of matches.slice(start, start + 50)) {
      const button = document.createElement('button')
      const active = group === v.target
      const percent = (100 * group.count) / v.offset.count
      button.className = 'target'
      button.setAttribute('aria-pressed', active)
      button.innerHTML =
        '<span class="row"><span class="name"></span><span class="qty"></span></span><span class="rail"><span></span></span>'
      const name = targetName(group)
      button.querySelector('.name').textContent =
        roles.get(name) > 1 ? name + ' · ' + (group.items[0].role || 'Unknown') : name
      button.querySelector('.qty').textContent =
        fmt(group.count) + ' · ' + (percent < 0.1 ? '<0.1' : fmt(+percent.toFixed(1))) + '%'
      button.querySelector('.rail span').style.width = percent + '%'
      button.title = [targetName(group), group.items[0].role].filter(Boolean).join(' · ')
      button.onclick = () => {
        filters.target = active ? null : group.key
        filters.size = null
        refresh()
      }
      list.append(button)
    }
    if (start + 50 < matches.length) {
      const more = document.createElement('button')
      more.className = 'plain'
      more.textContent = 'Show more controls'
      more.onclick = () => {
        more.remove()
        add(start + 50)
      }
      list.append(more)
    }
  }
  add(0)
  list.scrollTop = previous
  $('controlsCount').textContent = v?.targets.length ?? 0
  $('clear').hidden = !v?.target
}
$('search').oninput = () => ranking(current)

function refresh() {
  const v = Heatmap.view(dataset.points, filters)
  const total = Heatmap.total(dataset.points)
  const changed = current?.scope !== v?.scope
  if (current?.frame !== v?.frame) $('search').value = ''
  current = v
  if (v)
    filters = {
      screen: v.screen.key,
      window: v.window.key,
      scroll: v.offset.key,
      target: v.target?.key,
      local: !!v.local,
      size: v.local?.key,
    }
  select(
    'screen',
    v?.screens ?? [{ key: 'Drafts' }],
    v?.screen.key ?? 'Drafts',
    (g) => g.key || 'Unnamed screen',
  )
  select('size', v?.windows ?? [{ key: '440 × 420' }], v?.window.key ?? '440 × 420')
  select('offset', v?.offsets ?? [], v?.offset.key, (g) => 'Scroll ' + g.key)
  select('localSize', v?.sizes ?? [], v?.local?.key)
  $('offsetWrap').hidden = !(v?.offsets.length > 1)
  $('localWrap').hidden = !v?.local
  $('local').disabled = !v || !(v.target?.items ?? v.offset.items).some((p) => p.local)
  $('local').title = $('local').disabled
    ? 'Requires a named control with target coordinates and dimensions'
    : 'Inspect a named control in its own coordinates'
  $('local').setAttribute('aria-pressed', !!v?.local)
  $('whole').setAttribute('aria-pressed', !v?.local)
  $('waiting').hidden = !!v
  $('count').textContent = fmt(v?.count ?? 0)
  $('caption').textContent = !v
    ? 'Waiting for the first press'
    : v.count === total
      ? 'All presses in this dataset'
      : 'of ' + fmt(total) + ' presses · ' + ((100 * v.count) / total).toFixed(1) + '%'
  $('map').setAttribute(
    'aria-label',
    (v?.screen.key || 'Unnamed screen') +
      (v?.target ? ' / ' + targetName(v.target) : '') +
      ' · ' +
      fmt(v?.count ?? 0) +
      ' presses',
  )
  for (const id of ['export', 'save', 'image']) $(id).disabled = !v
  ranking(v)
  if (changed || !v) {
    clearTimeout(toastTimer)
    $('toast').hidden = true
    resetRadius()
    $('probe').hidden = $('tip').hidden = true
    $('coordinates').textContent = v?.local ? targetName(v.target) : 'Top-left origin'
  }
  resize()
  updateLayer()
}

function resetRadius() {
  const max = Math.max(2, Math.min(200, Math.ceil(Math.min(current?.w ?? 440, current?.h ?? 420) / 2)))
  $('radius').max = dots ? 12 : max
  $('radius').value = dots
    ? defaults.pointSize
    : Math.min(defaults.radius, Math.max(2, Math.round(max * 0.62)))
}
function resize() {
  const w = current?.w ?? 440,
    h = current?.h ?? 420
  const fit = Math.min((stage.clientWidth - 56) / w, (stage.clientHeight - 64) / h)
  $('surface').style.width = Math.max(1, w * fit) + 'px'
  $('surface').style.height = Math.max(1, h * fit) + 'px'
}
new ResizeObserver(resize).observe(stage)

function backdrop() {
  const v = current
  if (!v) return { image: demoImages.get('Drafts') }
  if (backgrounds.has(v.scope)) return { image: backgrounds.get(v.scope) }
  const { windowKey, w, h } = v.window.items[0]
  const demo =
    source !== 'import' &&
    (!windowKey || windowKey === 'main') &&
    w === 440 &&
    h === 420 &&
    v.offset.key === '0, 0'
  const image = backgrounds.has(v.frame)
    ? backgrounds.get(v.frame)
    : demo
      ? demoImages.get(v.screen.key)
      : null
  if (!image || !v.local) return { image }
  const rect = Heatmap.crop(v)
  return rect ? { image, rect } : { image: null }
}

// Render at a bounded resolution, independent of display scaling and file input.
const palette = [
  [66, 73, 255],
  [4, 170, 255],
  [32, 225, 197],
  [231, 242, 55],
  [255, 147, 35],
  [255, 51, 33],
]
function paintDensity(ctx, points, scale) {
  const w = layer.width,
    h = layer.height
  const { values, peak } = Heatmap.density(points, w, h, Number($('radius').value) * scale)
  const pixels = ctx.createImageData(w, h)
  for (let i = 0; i < values.length; i++) {
    if (values[i] <= 0) continue
    const t = Math.sqrt(values[i] / peak)
    const stop = t * (palette.length - 1)
    const j = Math.min(palette.length - 2, Math.floor(stop))
    for (let c = 0; c < 3; c++) {
      pixels.data[4 * i + c] = palette[j][c] + (palette[j + 1][c] - palette[j][c]) * (stop - j)
    }
    pixels.data[4 * i + 3] = 255 * Math.min(1, t * 3.6)
  }
  ctx.putImageData(pixels, 0, 0)
}

function updateLayer() {
  const v = current
  const width = v?.w ?? 440,
    height = v?.h ?? 420
  const longest = Math.max(width, height)
  const scale = Math.min(1600 / longest, Math.max(1, 900 / longest))
  layer.width = Math.max(1, Math.round(width * scale))
  layer.height = Math.max(1, Math.round(height * scale))
  canvas.width = layer.width
  canvas.height = layer.height
  const ctx = layer.getContext('2d')
  if (v && dots) {
    const r = Number($('radius').value)
    ctx.fillStyle = '#ff5725'
    ctx.strokeStyle = '#612517'
    ctx.lineWidth = 1.3
    for (const p of v.plotted) {
      ctx.beginPath()
      ctx.arc(p.x * layer.width, p.y * layer.height, r, 0, 2 * Math.PI)
      ctx.fill()
      ctx.stroke()
    }
  } else if (v) paintDensity(ctx, v.plotted, scale)
  composite()
}

function composite() {
  const w = canvas.width,
    h = canvas.height
  const ctx = canvas.getContext('2d')
  const { image, rect = [0, 0, 1, 1] } = backdrop()
  ctx.globalAlpha = 1
  ctx.fillStyle = '#fcfcfc'
  ctx.fillRect(0, 0, w, h)
  if (image?.naturalWidth) {
    const [x, y, sw, sh] = rect
    ctx.drawImage(image, x * image.width, y * image.height, sw * image.width, sh * image.height, 0, 0, w, h)
  } else {
    ctx.strokeStyle = '#dee2e9'
    ctx.lineWidth = Math.max(w, h) / 950
    ctx.beginPath()
    for (let i = 1; i < 10; i++) {
      ctx.moveTo((w * i) / 10, 0)
      ctx.lineTo((w * i) / 10, h)
      ctx.moveTo(0, (h * i) / 10)
      ctx.lineTo(w, (h * i) / 10)
    }
    ctx.stroke()
  }
  ctx.globalAlpha = Number($('opacity').value) / 100
  ctx.drawImage(layer, 0, 0)
  $('remove').hidden = !image || !current
  $('imageLabel').textContent = image ? 'Replace screenshot' : 'Add screenshot'
  for (const id of ['radius', 'opacity']) {
    const slider = $(id)
    slider.style.setProperty(
      '--progress',
      (100 * (slider.value - slider.min)) / (slider.max - slider.min) + '%',
    )
  }
  $('rval').value = $('radius').value + (dots ? ' px' : ' pt')
  $('oval').value = $('opacity').value + '%'
}

function switchMode(showDots) {
  dots = showDots
  resetRadius()
  $('density').setAttribute('aria-pressed', !dots)
  $('points').setAttribute('aria-pressed', dots)
  $('dotLegend').hidden = !dots
  $('legend').hidden = dots
  $('radiusLabel').textContent = dots ? 'Point size' : 'Radius'
  updateLayer()
}
$('density').onclick = () => switchMode(false)
$('points').onclick = () => switchMode(true)
$('reset').onclick = () => {
  $('opacity').value = defaults.opacity
  switchMode(false)
}
$('radius').oninput = () => {
  cancelAnimationFrame(frameRequest)
  frameRequest = requestAnimationFrame(updateLayer)
}
$('opacity').oninput = composite
$('screen').onchange = (e) => {
  filters = { screen: e.target.value }
  refresh()
}
$('size').onchange = (e) => {
  filters = { screen: filters.screen, window: e.target.value }
  refresh()
}
$('offset').onchange = (e) => {
  filters = { screen: filters.screen, window: filters.window, scroll: e.target.value }
  refresh()
}
$('localSize').onchange = (e) => {
  filters.size = e.target.value
  refresh()
}
$('clear').onclick = () => {
  filters.target = null
  refresh()
}
$('whole').onclick = () => {
  filters.local = false
  refresh()
}
$('local').onclick = () => {
  if (!current.target) filters.target = current.targets.find((g) => g.items.some((p) => p.local)).key
  filters.local = true
  refresh()
}

canvas.onpointermove = (event) => {
  if (!current) return
  const bounds = canvas.getBoundingClientRect()
  const x = event.clientX - bounds.left,
    y = event.clientY - bounds.top
  const px = (x / bounds.width) * current.w,
    py = (y / bounds.height) * current.h
  const radius = dots
    ? Math.max(1, Math.round((Number($('radius').value) * current.w) / layer.width))
    : Number($('radius').value)
  let count = 0
  for (const p of current.plotted) {
    if ((px - p.x * current.w) ** 2 + (py - p.y * current.h) ** 2 <= radius ** 2) count += p.count
  }
  const probe = $('probe')
  probe.hidden = false
  Object.assign(probe.style, {
    left: x + 'px',
    top: y + 'px',
    width: (2 * radius * bounds.width) / current.w + 'px',
    height: (2 * radius * bounds.height) / current.h + 'px',
  })
  const tip = $('tip')
  tip.hidden = false
  tip.textContent =
    fmt(count) +
    (count === 1 ? ' press' : ' presses') +
    ' within ' +
    radius +
    ' pt\n' +
    Math.round(px) +
    ', ' +
    Math.round(py) +
    ' pt'
  const stageRect = stage.getBoundingClientRect()
  tip.style.left = Math.min(stageRect.width - tip.offsetWidth - 8, event.clientX - stageRect.left + 14) + 'px'
  tip.style.top = Math.min(stageRect.height - tip.offsetHeight - 8, event.clientY - stageRect.top + 14) + 'px'
}
canvas.onpointerleave = () => {
  $('probe').hidden = $('tip').hidden = true
}

function notify(message) {
  const el = $('toast')
  el.hidden = false
  el.textContent = message
  clearTimeout(toastTimer)
  toastTimer = setTimeout(() => {
    el.hidden = true
  }, 4800)
}

function download(blob, name) {
  const link = document.createElement('a')
  link.href = URL.createObjectURL(blob)
  link.download = name
  link.click()
  setTimeout(() => URL.revokeObjectURL(link.href), 30000)
}
$('export').onclick = () => {
  try {
    canvas.toBlob((blob) =>
      blob ? download(blob, 'rune-heatmap.png') : notify('Unable to encode this image.'),
    )
  } catch {
    notify('This browser blocked the screenshot. Remove it and try again.')
  }
}
$('save').onclick = () => {
  const rows = dataset.points.map((p) => ({
    screen: p.screen,
    rune_window: p.windowKey || undefined,
    rune_key: p.key,
    rune_role: p.role,
    rune_width: p.w,
    rune_height: p.h,
    rune_x: p.x,
    rune_y: p.y,
    rune_target_x: p.local?.x,
    rune_target_y: p.local?.y,
    rune_target_width: p.local?.w,
    rune_target_height: p.local?.h,
    rune_scroll_x: p.sx,
    rune_scroll_y: p.sy,
    count: p.count,
  }))
  download(new Blob([JSON.stringify(rows)], { type: 'application/json' }), 'rune-heatmap.json')
}
function openDialog(sql) {
  $('error').hidden = true
  $('instructions').open = sql
  $('copy').textContent = 'Copy SQL'
  $('resume').hidden = !canStream
  $('importer').showModal()
}
$('import').onclick = () => openDialog(false)
$('sql').onclick = () => openDialog(true)
$('dismiss').onclick = () => $('importer').close()
$('copy').onclick = async () => {
  try {
    await navigator.clipboard.writeText($('query').textContent)
    $('copy').textContent = 'Copied'
  } catch {
    const range = document.createRange()
    range.selectNodeContents($('query'))
    getSelection().removeAllRanges()
    getSelection().addRange(range)
    $('copy').textContent = 'Selected · use your copy shortcut'
  }
}
$('sample').onclick = sample
$('choose').onclick = () => $('dataFile').click()
$('image').onclick = () => $('imageFile').click()
$('remove').onclick = () => {
  backgrounds.set(current.scope, null)
  updateLayer()
}

async function screenshot(file) {
  if (!current) throw Error('Load press data before adding a screenshot.')
  if (!['image/png', 'image/jpeg', 'image/webp'].includes(file.type))
    throw Error('Choose a PNG, JPEG or WebP screenshot.')
  const { scope, w, h } = current
  const image = new Image()
  image.src = URL.createObjectURL(file)
  try {
    await image.decode()
  } finally {
    URL.revokeObjectURL(image.src)
  }
  if (current?.scope !== scope) throw Error('The selected view changed. Try again.')
  const ratio = image.naturalWidth / image.naturalHeight
  if (Math.abs(ratio / (w / h) - 1) > 0.01)
    throw Error('Choose a screenshot matching ' + w + ' × ' + h + ' or the same aspect ratio.')
  backgrounds.set(scope, image)
  updateLayer()
}

async function openFile(file, asImage) {
  if (!file) return
  try {
    if (asImage) await screenshot(file)
    else load('import', Heatmap.decode(Heatmap.parse(await file.text())), file.name)
  } catch (err) {
    if (!$('importer').open) return notify(err.message)
    $('error').textContent = err.message
    $('error').hidden = false
  }
}
for (const id of ['dataFile', 'imageFile']) {
  $(id).onchange = (e) => {
    openFile(e.target.files[0], id === 'imageFile')
    e.target.value = ''
  }
}
document.ondragover = (e) => {
  e.preventDefault()
  document.body.classList.add('drag')
}
document.ondragleave = () => document.body.classList.remove('drag')
document.ondrop = (e) => {
  e.preventDefault()
  document.body.classList.remove('drag')
  const file = e.dataTransfer.files[0]
  openFile(file, !$('importer').open && file?.type.startsWith('image/'))
}

// Only the example's own loopback URL enables polling. Stop when the user
// imports a file and discard pending responses if the source changed.
let fetching = false
async function poll() {
  if (!canStream || source !== 'live' || paused || fetching || document.hidden) return
  const session = dataset
  fetching = true
  try {
    const response = await fetch('points?after=' + lastTotal, { cache: 'no-store', redirect: 'error' })
    if (!response.ok) throw Error('Feed unavailable')
    const result = response.status === 204 ? null : await response.json()
    if (dataset !== session || paused) return
    $('source').textContent = 'Live demo'
    $('source').dataset.mode = 'live'
    if (!result) return
    const rows = result.results
    dataset = rows.length ? Heatmap.decode(rows) : { points: [] }
    lastTotal = result.total
    $('filename').textContent =
      result.total > rows.length ? 'Latest ' + fmt(rows.length) + ' presses' : 'Local Rune window'
    refresh()
  } catch {
    if (session === dataset && !paused) {
      $('source').textContent = 'Disconnected'
      $('source').dataset.mode = 'idle'
    }
  } finally {
    fetching = false
  }
}
function live() {
  load('live', { points: [] }, 'Local Rune window')
  poll()
}
$('pause').onclick = () => {
  paused = !paused
  $('pause').textContent = paused ? 'Resume' : 'Pause'
  $('source').textContent = paused ? 'Paused' : 'Live demo'
  $('source').dataset.mode = paused ? 'idle' : 'live'
  poll()
}
$('resume').onclick = live
for (const [screen, src] of Object.entries(demoScreenshots)) {
  const image = new Image()
  demoImages.set(screen, image)
  image.onload = composite
  image.src = src
}
if (canStream) {
  live()
  setInterval(poll, 1000)
} else sample()
