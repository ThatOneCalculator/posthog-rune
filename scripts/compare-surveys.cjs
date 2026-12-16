// Render the actual PostHog preview bundle and native Rune gallery against
// the same questions. See docs/surveys.md for the pinned dependencies.
const assert = require('node:assert/strict')
const { execFileSync } = require('node:child_process')
const fs = require('node:fs')
const path = require('node:path')
const { chromium } = require('playwright')
const { surveys } = require('../examples/survey/surveys.json')

const root = path.resolve(__dirname, '..')
const out = path.join(root, 'target', 'survey-comparison')
const sdk = path.resolve(process.argv[2] || path.join(root, 'node_modules/posthog-js'))
const example = path.join(root, 'target', 'debug', 'examples', process.platform === 'win32' ? 'survey.exe' : 'survey')
const viewport = { width: 720, height: 520 }

async function main() {
    const version = JSON.parse(fs.readFileSync(path.join(sdk, 'package.json'))).version
    assert.equal(version, '1.462.0')
    fs.mkdirSync(out, { recursive: true })
    const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH })
    try {
        const page = await browser.newPage({ viewport })
        // No requests leave the browser, including those for assets or analytics.
        await page.route('**/*', route => route.abort())
        await page.route('https://survey.test/survey-preview.png', route =>
            route.fulfill({ path: path.join(root, 'docs', 'heatmap.png'), contentType: 'image/png' }))
        await page.setContent('<!doctype html><base href="https://survey.test/"><body style="margin:0;font-family:Arial,Liberation Sans,Helvetica,Inter,sans-serif"></body>')
        await page.evaluate(async source => {
            const blob = new Blob([source], { type: 'application/javascript' })
            window.sdk = await import(URL.createObjectURL(blob))
        }, fs.readFileSync(path.join(sdk, 'dist/surveys-preview.js'), 'utf8'))
        const cases = surveys.filter(s => s.id !== 'flow').map(({ id }) => ({ name: id, id }))
        cases.push(
            { name: 'selected', id: 'export', select: ['4'], controls: ['rating-4'] },
            { name: 'radio', id: 'single_choice', select: ['Search engine'], controls: ['choice-0'] },
            { name: 'checked', id: 'multiple_choice', select: ['Search engine', 'Other'], controls: ['choice-0', 'choice-2'] },
            { name: 'desktop', id: 'open', width: 1024 },
            { name: 'thanks', id: 'export', index: 1, controls: ['rating-4', 'submit'] },
            { name: 'rich-thanks', id: 'rich', index: 1, controls: ['rating-4', 'submit'] },
            { name: 'intro', id: 'flow', index: 'intro' },
            { name: 'first', id: 'flow', controls: ['submit'] },
            { name: 'optional', id: 'flow', index: 1, controls: ['submit', 'choice-0', 'submit'] },
        )
        const rows = []
        for (const { name, id, select = [], index = 0, controls = [], width = viewport.width } of cases) {
            const survey = surveys.find(s => s.id === id)
            await page.setViewportSize({ width, height: viewport.height })
            await page.evaluate(({ survey, index }) => {
                document.body.replaceChildren()
                const parentElement = document.createElement('div')
                document.body.appendChild(parentElement)
                window.sdk.renderSurveysPreview({
                    survey, parentElement, previewPageIndex: index === 'intro' ? window.sdk.INTRO_SCREEN_PREVIEW_INDEX : index,
                    forceDisableHtml: false, positionStyles: {},
                })
            }, { survey, index })
            for (const value of select) await page.getByText(value, { exact: true }).click()
            await page.mouse.move(0, 0)
            await page.waitForTimeout(400)
            if (name === 'rich') {
                await page.getByAltText('Heatmap of the Rune desktop editor').evaluate(img => img.decode())
            }
            const bounds = await page.locator('.ph-survey').boundingBox()
            const web = path.join(out, name + '-web.png')
            const native = path.join(out, name + '-rune.png')
            const script = path.join(out, name + '.json')
            const clicks = [{ t: 0.1, key: id }]
            // Pause virtual time while the app awaits the loopback response.
            controls.forEach((key, i) => clicks.push({ t: 0.4 + i * 0.2, key: 'ph-survey-' + key, wait_s: 4 }))
            clicks.push({ t: 1, type: 'move', x: 0, y: 0 })
            fs.writeFileSync(script, JSON.stringify(clicks))
            await page.screenshot({ path: web })
            execFileSync(example, ['--snap', native, '--settle', '--size', width + 'x' + viewport.height, '--scale', '1',
                '--at', '1.2', '--script', script], { cwd: root })
            // Compare just the popover side of the viewport. Text antialiasing
            // differs between engines, so keep both images for visual review.
            const difference = await page.evaluate(async sources => {
                const images = await Promise.all(sources.map(async src => {
                    const img = new Image()
                    img.src = 'data:image/png;base64,' + src
                    await img.decode()
                    const canvas = document.createElement('canvas')
                    canvas.width = 360
                    canvas.height = 520
                    const ctx = canvas.getContext('2d')
                    ctx.drawImage(img, canvas.width - img.width, 0)
                    return ctx.getImageData(0, 0, canvas.width, canvas.height).data
                }))
                let changed = 0
                for (let i = 0; i < images[0].length; i += 4) {
                    if ([0, 1, 2].some(c => Math.abs(images[0][i+c] - images[1][i+c]) > 32)) changed++
                }
                return changed
            }, [web, native].map(file => fs.readFileSync(file).toString('base64')))
            console.log(name, bounds, difference, 'pixels differ by >32/255 per channel')
            assert.ok(difference < 0.05 * 360 * viewport.height, name + ' differs substantially. Inspect the PNGs in ' + out)
            const shots = [web, native].map(file => {
                const pixels = fs.readFileSync(file).toString('base64')
                return '<div class="frame" style="height:' + (bounds.height+32) +
                    'px"><img src="data:image/png;base64,' + pixels + '"></div>'
            })
            rows.push('<section id="' + name + '">' + shots.join('') + '</section>')
        }
        const html = `<!doctype html><meta charset="utf-8"><title>Survey comparison</title>
        <style>
            body { margin:0; background:#f4f4f5; color:#15161a; font:600 15px Arial,sans-serif }
            main { padding:16px; width:736px }
            header, section { display:grid; grid-template-columns:360px 360px; gap:16px }
            header { padding:4px 0 16px; text-align:center }
            section + section { margin-top:16px }
            .frame { position:relative; overflow:hidden; border-radius:8px; background:white }
            img { position:absolute; bottom:0; right:0 }
        </style>
        <main><header><span>posthog-js ${version}</span><span>posthog-rune</span></header>
        ${rows.join('')}</main>`
        fs.writeFileSync(path.join(out, 'index.html'), html)
        await page.setViewportSize({ width: 768, height: 1200 })
        await page.setContent(html)
        await page.evaluate(() => {
            for (const section of document.querySelectorAll('section')) {
                if (!['export','emoji','single_choice','rich','thanks'].includes(section.id)) section.remove()
            }
        })
        await page.locator('main').screenshot({ path: path.join(out, 'comparison.png') })
    } finally {
        await browser.close()
    }
}

main().catch(error => { console.error(error); process.exitCode = 1 })
