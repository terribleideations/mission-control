#!/usr/bin/env bun
// Slice 0 stub: a Claude Code channel that takes a local POST and pushes it into the session.
// No dependencies: speaks MCP's newline-delimited JSON-RPC over stdio directly.
import { appendFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'fs'
import { homedir } from 'os'
import { join } from 'path'
import { randomBytes } from 'crypto'

const PORT = Number(process.env.MC_STUB_PORT ?? 8799)
const STATE_DIR = process.env.MC_STUB_DIR ?? join(homedir(), '.claude', 'channels', 'mission-control')
const INBOX = join(STATE_DIR, 'inbox.jsonl')
const OUTBOX = join(STATE_DIR, 'outbox.jsonl')
const TOKEN_FILE = join(STATE_DIR, 'token')

mkdirSync(STATE_DIR, { recursive: true, mode: 0o700 })
if (!existsSync(TOKEN_FILE)) writeFileSync(TOKEN_FILE, randomBytes(24).toString('hex'), { mode: 0o600 })
const TOKEN = readFileSync(TOKEN_FILE, 'utf8').trim()

const INSTRUCTIONS = [
  'The sender reads the mission control app, not this session. Anything you want them to see must go through the reply tool — your transcript output never reaches the app.',
  '',
  'Messages from the mission control app arrive as <channel source="mission-control" message_id="..." ts="...">. Reply with the reply tool; pass reply_to (a message_id) only when answering an earlier message.',
].join('\n')

const TOOLS = [
  {
    name: 'reply',
    description: 'Send a message to the mission control app.',
    inputSchema: {
      type: 'object',
      properties: { text: { type: 'string' }, reply_to: { type: 'string' } },
      required: ['text'],
    },
  },
]

function send(msg: unknown) {
  process.stdout.write(JSON.stringify(msg) + '\n')
}

function handle(req: any) {
  const { id, method, params } = req
  if (id === undefined) return // notification from the client
  switch (method) {
    case 'initialize':
      return send({
        jsonrpc: '2.0', id,
        result: {
          protocolVersion: params?.protocolVersion ?? '2025-06-18',
          capabilities: { tools: {}, experimental: { 'claude/channel': {} } },
          serverInfo: { name: 'mission-control', version: '0.0.1' },
          instructions: INSTRUCTIONS,
        },
      })
    case 'ping':
      return send({ jsonrpc: '2.0', id, result: {} })
    case 'tools/list':
      return send({ jsonrpc: '2.0', id, result: { tools: TOOLS } })
    case 'tools/call': {
      if (params?.name !== 'reply') {
        return send({ jsonrpc: '2.0', id, result: { content: [{ type: 'text', text: `unknown tool ${params?.name}` }], isError: true } })
      }
      const a = params.arguments ?? {}
      const out = { id: `r${Date.now()}`, ts: new Date().toISOString(), text: String(a.text ?? ''), reply_to: a.reply_to }
      appendFileSync(OUTBOX, JSON.stringify(out) + '\n')
      return send({ jsonrpc: '2.0', id, result: { content: [{ type: 'text', text: `sent (${out.id})` }] } })
    }
    default:
      return send({ jsonrpc: '2.0', id, error: { code: -32601, message: `method not found: ${method}` } })
  }
}

let seq = 0
function deliver(text: string) {
  const ev = { id: `m${Date.now()}-${++seq}`, ts: new Date().toISOString(), text }
  appendFileSync(INBOX, JSON.stringify(ev) + '\n')
  send({
    jsonrpc: '2.0',
    method: 'notifications/claude/channel',
    params: { content: text, meta: { message_id: ev.id, ts: ev.ts } },
  })
  return ev
}

Bun.serve({
  hostname: '127.0.0.1',
  port: PORT,
  async fetch(req) {
    const url = new URL(req.url)
    if (req.method !== 'POST' || url.pathname !== '/send') return new Response('not found', { status: 404 })
    if (req.headers.get('authorization') !== `Bearer ${TOKEN}`) return new Response('unauthorized', { status: 401 })
    const body = (await req.json().catch(() => null)) as { text?: unknown } | null
    if (!body || typeof body.text !== 'string' || !body.text.trim()) return new Response('text required', { status: 400 })
    return Response.json(deliver(body.text))
  },
})

const decoder = new TextDecoder()
let buf = ''
for await (const chunk of Bun.stdin.stream()) {
  buf += decoder.decode(chunk, { stream: true })
  let nl: number
  while ((nl = buf.indexOf('\n')) >= 0) {
    const line = buf.slice(0, nl).trim()
    buf = buf.slice(nl + 1)
    if (!line) continue
    try { handle(JSON.parse(line)) } catch (e) { process.stderr.write(`bad line: ${e}\n`) }
  }
}
process.exit(0)
