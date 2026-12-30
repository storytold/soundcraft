// Real-browser check of window.orion-studio (the page command API from craft-web-api): serve a built
// copy of the web app, load it in headless Chromium and drive every function the crate installs.
//
// Usage, from a folder where Playwright is installed (`npm i playwright`, then `npx playwright install chromium`):
//   node <repo>/apps/orion-web/tests/page-api.mjs <site folder>
// The site folder is a built copy of the web app: `trunk build --release` in apps/orion-web
// (dist/web), or the unpacked `packaging/web/package.sh` zip. Exits non-zero on the first failed check.
//
// Not repeated here: the 30 s request timeout belongs to craft-web-api and is covered by that crate's own
// tests. The limit on calls waiting for the app (64) is exercised below: it needs a craft-web-api that has it
// (craft-libs#733) and the app's own bounded queue.
import { createRequire } from 'node:module'
import http from 'node:http'
import { readFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import assert from 'node:assert/strict'

const dir = process.argv[2]
if (!dir) { console.error('usage: node page-api.mjs <site folder>'); process.exit(2) }
const cwd = path.resolve(process.cwd())
const tmp = path.resolve(os.tmpdir())
const rootDir = path.resolve(cwd, dir)
const inAllowedRoot =
  rootDir === cwd ||
  rootDir.startsWith(cwd + path.sep) ||
  rootDir === tmp ||
  rootDir.startsWith(tmp + path.sep)
if (!inAllowedRoot) {
  console.error('site folder must be inside the current working directory or system temp directory')
  process.exit(2)
}
const rootPrefix = rootDir.endsWith(path.sep) ? rootDir : rootDir + path.sep
const require = createRequire(path.join(process.cwd(), 'noop.js'))
const { chromium } = (() => { try { return require('playwright') } catch { return require('@playwright/test') } })()

const types = { '.html': 'text/html', '.js': 'text/javascript', '.wasm': 'application/wasm', '.png': 'image/png' }
const server = http.createServer(async (req, res) => {
  const route = decodeURIComponent(req.url.split('?')[0])
  const relPath = (route === '/' ? 'index.html' : route).replace(/^\/+/, '')
  const file = path.resolve(rootDir, relPath)
  if (!file.startsWith(rootPrefix)) {
    res.writeHead(403)
    res.end()
    return
  }
  try {
    const body = await readFile(file)
    res.writeHead(200, { 'content-type': types[path.extname(file)] || 'application/octet-stream' })
    res.end(body)
  } catch { res.writeHead(404); res.end() }
})
await new Promise((ok) => server.listen(0, '127.0.0.1', ok))
const origin = `http://127.0.0.1:${server.address().port}`
const browser = await chromium.launch({ headless: true, args: ['--disable-gpu'] })
try {
  const page = await (await browser.newContext({ viewport: { width: 1280, height: 900 } })).newPage()
  const errors = []
  page.on('pageerror', (e) => errors.push(e.message))
  // ?webgl forces the WebGL2 backend: headless Chromium has no WebGPU adapter.
  await page.goto(`${origin}/?webgl`)
  await page.locator('canvas').first().waitFor({ timeout: 180_000 })
  await page.waitForFunction(() => window.orion-studio && typeof window.orion-studio.request === 'function', null, { timeout: 180_000 })

  const names = await page.evaluate(() => Object.keys(window.orion-studio).sort((a, b) => a.localeCompare(b)))
  for (const f of ['request', 'execute', 'commands', 'docInspect', 'uiInspect', 'screenshot']) {
    assert(names.includes(f), `window.orion-studio.${f} is installed (found: ${names.join(' ')})`)
  }

  // A call that rejects is reported, not thrown, so each check can look at the error.
  const call = (fn, ...args) => page.evaluate(async ([fn, args]) => {
    try { return { ok: true, value: await window.orion-studio[fn](...args) } }
    catch (e) { return { ok: false, error: String((e && e.message) || e), isError: e instanceof Error } }
  }, [fn, args])

  const commands = await call('commands')
  assert(commands.ok && Array.isArray(commands.value) && commands.value.length > 0, `commands() lists the commands: ${JSON.stringify(commands).slice(0, 200)}`)
  assert(commands.value.some((c) => c.id === 'track.new'), 'commands() includes track.new')

  const doc = await call('docInspect')
  assert(doc.ok && typeof doc.value === 'object', `docInspect() resolves with an object: ${JSON.stringify(doc).slice(0, 200)}`)
  const ui = await call('uiInspect')
  assert(ui.ok && typeof ui.value === 'object', `uiInspect() resolves with an object: ${JSON.stringify(ui).slice(0, 200)}`)

  // execute changes the session, and docInspect shows it.
  const docBefore = await call('docInspect')
  assert(docBefore.ok, `docInspect() resolves before execute: ${JSON.stringify(docBefore).slice(0, 200)}`)
  const ran = await call('execute', 'track.new', {})
  assert(ran.ok, `execute('track.new') resolves: ${JSON.stringify(ran).slice(0, 300)}`)
  const docAfter = await call('docInspect')
  assert(docAfter.ok, `docInspect() resolves after execute: ${JSON.stringify(docAfter).slice(0, 200)}`)
  assert.notEqual(JSON.stringify(docBefore.value), JSON.stringify(docAfter.value), 'docInspect() changes after execute(track.new)')

  // Failures reject with an Error that names what went wrong.
  const unknownCommand = await call('execute', 'no.such.command', {})
  assert(!unknownCommand.ok && unknownCommand.isError && unknownCommand.error.includes('no.such.command'), `execute of an unknown command rejects with an Error naming it: ${JSON.stringify(unknownCommand)}`)
  const unknownMethod = await call('request', 'no.such.method', {})
  assert(!unknownMethod.ok && unknownMethod.isError && unknownMethod.error.includes('no.such.method'), `an unknown method rejects with an Error naming it: ${JSON.stringify(unknownMethod)}`)

  const shot = await call('screenshot')
  assert(shot.ok, `screenshot() resolves: ${JSON.stringify(shot).slice(0, 200)}`)
  const data = shot.value && shot.value.data
  assert(typeof data === 'string' && data.length > 1000, 'screenshot() carries base64 data')
  assert.equal(Buffer.from(data, 'base64').subarray(1, 4).toString(), 'PNG', 'the screenshot is a PNG')

  // Several calls at once all settle.
  const settled = await page.evaluate(() => Promise.all([1, 2, 3, 4, 5].map(() => window.orion-studio.uiInspect())).then((r) => r.length))
  assert.equal(settled, 5, 'five concurrent calls all settle')

  // Overload: far more calls than may wait at once. The ones over the limit are refused at once as busy, the
  // ones within it are answered, and the page can call again afterwards (the slots came back).
  const burst = await page.evaluate(() => Promise.all(
    Array.from({ length: 300 }, () => window.orion-studio.uiInspect().then(() => 'ok', (e) => String((e && e.message) || e))),
  ))
  const refused = burst.filter((r) => r !== 'ok')
  console.log(`burst of ${burst.length}: ${burst.length - refused.length} answered, ${refused.length} refused (${refused[0]})`)
  assert(refused.length > 0, 'calls beyond the limit are refused')
  assert(refused.every((r) => /busy/i.test(r)), `every refusal says busy: ${refused.find((r) => !/busy/i.test(r))}`)
  assert(burst.includes('ok'), 'the calls within the limit are answered')
  assert.equal(burst.length, 300, 'every call settled, none was left waiting')
  const afterBurst = await call('uiInspect')
  assert(afterBurst.ok, `a call after the burst is accepted again: ${JSON.stringify(afterBurst).slice(0, 200)}`)

  assert.deepEqual(errors, [], 'no uncaught page errors')
  console.log('PASS window.orion-studio: all six functions, the failure paths and concurrent calls work against the real app')
} finally {
  await browser.close()
  server.close()
}
