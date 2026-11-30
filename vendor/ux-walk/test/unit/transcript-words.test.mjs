import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { execFileSync } from 'node:child_process';
import * as transcription from '../../src/transcribe.mjs';

test('live word requests accept successful silence and do not retry ambiguous submissions', async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'ux-walk-word-job-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const audio = path.join(dir, 'synthetic.m4a');
  fs.writeFileSync(audio, 'synthetic mocked request body');
  const old = process.env.ELEVENLABS_API_KEY;
  process.env.ELEVENLABS_API_KEY = 'synthetic-test-key';
  t.after(() => { if (old === undefined) delete process.env.ELEVENLABS_API_KEY; else process.env.ELEVENLABS_API_KEY = old; });
  let calls = 0;
  t.mock.method(globalThis, 'fetch', async () => { calls++; return new Response(JSON.stringify({ words: [] })); });
  assert.deepEqual(await transcription.transcribeWords(audio, { transcriber: 'elevenlabs' }, { log: () => {} }), []);
  assert.equal(calls, 1);
  globalThis.fetch = async () => { calls++; throw new Error('Ambiguous dropped response'); };
  await assert.rejects(transcription.transcribeWords(audio, { transcriber: 'elevenlabs' }, { log: () => {} }), /Ambiguous/);
  assert.equal(calls, 2);
  assert.equal(fs.existsSync(path.join(dir, 'transcript.srt')), false);
});

test('disabled provider makes no request and unsupported word providers are explicit', async (t) => {
  t.mock.method(globalThis, 'fetch', () => { throw new Error('unexpected network'); });
  assert.deepEqual(await transcription.transcribeWords('unused', { transcriber: 'none' }), []);
  await assert.rejects(transcription.transcribeWords('unused', { transcriber: 'descript' }), /word|supported/);
});

test('live requests carry real cancellation to the provider fetch', async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'ux-walk-cancel-job-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const audio = path.join(dir, 'synthetic.m4a');
  fs.writeFileSync(audio, 'synthetic mocked request body');
  const old = process.env.ELEVENLABS_API_KEY;
  process.env.ELEVENLABS_API_KEY = 'synthetic-test-key';
  t.after(() => { if (old === undefined) delete process.env.ELEVENLABS_API_KEY; else process.env.ELEVENLABS_API_KEY = old; });
  const controller = new AbortController();
  t.mock.method(globalThis, 'fetch', async (_url, options) => {
    assert.equal(options.signal, controller.signal);
    return new Promise((_resolve, reject) => {
      controller.signal.addEventListener('abort', () => reject(controller.signal.reason), { once: true });
      controller.abort(new Error('Synthetic cancelled request'));
    });
  });
  await assert.rejects(transcription.transcribeWords(audio, { transcriber: 'elevenlabs' }, { signal: controller.signal, log: () => {} }), /Synthetic cancelled/);
});

function withEnv(t, vars) {
  for (const [k, v] of Object.entries(vars)) {
    const old = process.env[k];
    process.env[k] = v;
    t.after(() => { if (old === undefined) delete process.env[k]; else process.env[k] = old; });
  }
}

function silentAudio(t, seconds) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'ux-walk-cf-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const audio = path.join(dir, 'audio.mp3');
  execFileSync('ffmpeg', ['-v', 'error', '-f', 'lavfi', '-i', 'anullsrc=r=16000:cl=mono', '-t', String(seconds), audio]);
  return audio;
}

test('cloudflareWords maps word times, falls back to even spacing, and applies the chunk offset', () => {
  const words = transcription.cloudflareWords({ segments: [
    { start: 0, end: 2, text: ' hello there', words: [{ word: ' hello', start: 0, end: 0.5 }, { word: ' there', start: 0.6, end: 1 }] },
    { start: 2, end: 4, text: 'no word times' },
  ] }, 300);
  assert.deepEqual(words.map((w) => w.text), ['hello', 'there', 'no', 'word', 'times']);
  assert.equal(words[0].start, 300);
  assert.equal(words[1].end, 301);
  assert.equal(words[2].start, 302);
  assert.ok(Math.abs(words[4].end - 304) < 1e-9);
  assert.ok(words.every((w) => Number.isFinite(w.start) && Number.isFinite(w.end) && w.end >= w.start));
});

test('cloudflare provider sends 5-minute base64 chunks with the glossary prompt and offsets each chunk', async (t) => {
  const audio = silentAudio(t, 650);
  withEnv(t, { CLOUDFLARE_API_TOKEN: 'synthetic-cf-token' });
  const calls = [];
  t.mock.method(globalThis, 'fetch', async (url, init) => {
    calls.push({ url, init, body: JSON.parse(init.body) });
    return new Response(JSON.stringify({ success: true, result: { text: 'hi', segments: [{ start: 1, end: 2, text: 'hi', words: [{ word: 'hi', start: 1, end: 2 }] }] } }));
  });
  const words = await transcription.transcribeWords(audio, { transcriber: 'cloudflare', language: 'en', cloudflareAccountId: 'acct123' }, { terms: ['Sengi', 'Worm'], log: () => {} });
  assert.equal(calls.length, 3);
  assert.equal(calls[0].url, 'https://api.cloudflare.com/client/v4/accounts/acct123/ai/run/@cf/openai/whisper-large-v3-turbo');
  assert.equal(calls[0].init.method, 'POST');
  assert.equal(calls[0].init.headers.authorization, 'Bearer synthetic-cf-token');
  assert.equal(calls[0].body.language, 'en');
  assert.equal(calls[0].body.vad_filter, true);
  assert.equal(calls[0].body.initial_prompt, 'Sengi, Worm');
  assert.ok(Buffer.from(calls[0].body.audio, 'base64').length > 1000);
  assert.deepEqual(words.map((w) => w.start), [1, 301, 601]);
  assert.equal(words.provider, 'cloudflare');
});

test('cloudflare provider reports HTTP and API errors without the token', async (t) => {
  const audio = silentAudio(t, 5);
  withEnv(t, { CLOUDFLARE_API_TOKEN: 'synthetic-cf-token' });
  t.mock.method(globalThis, 'fetch', async () => new Response('{"success":false,"errors":[{"code":10000,"message":"Authentication error"}]}', { status: 403 }));
  await assert.rejects(transcription.transcribeWords(audio, { transcriber: 'cloudflare' }, { log: () => {} }), (e) => /Cloudflare 403/.test(e.message) && !e.message.includes('synthetic-cf-token'));
  globalThis.fetch = async () => new Response('{"success":false,"errors":[{"message":"bad"}]}');
  await assert.rejects(transcription.transcribeWords(audio, { transcriber: 'cloudflare' }, { log: () => {} }), /Cloudflare error/);
});

const QUOTA = JSON.stringify({ detail: { status: 'quota_exceeded', code: 'quota_exceeded', message: 'out of credits' } });

test('an ElevenLabs quota error falls back to Cloudflare once, when a Cloudflare token exists', async (t) => {
  const audio = silentAudio(t, 5);
  withEnv(t, { ELEVENLABS_API_KEY: 'synthetic-el', CLOUDFLARE_API_TOKEN: 'synthetic-cf' });
  const urls = [];
  t.mock.method(globalThis, 'fetch', async (url) => {
    urls.push(String(url));
    if (String(url).includes('elevenlabs')) return new Response(QUOTA, { status: 401 });
    return new Response(JSON.stringify({ success: true, result: { segments: [{ start: 0, end: 1, text: 'ok' }] } }));
  });
  const logs = [];
  const words = await transcription.transcribeWords(audio, { transcriber: 'elevenlabs' }, { log: (m) => logs.push(m) });
  assert.equal(urls.filter((u) => u.includes('elevenlabs')).length, 1, 'ElevenLabs is not asked again');
  assert.equal(urls.filter((u) => u.includes('cloudflare')).length, 1);
  assert.equal(words.provider, 'cloudflare');
  assert.deepEqual(words.map((w) => w.text), ['ok']);
  assert.ok(logs.some((m) => /out of credits/.test(m)));
});

test('an ElevenLabs quota error with no Cloudflare token fails and never retries the billable provider', async (t) => {
  const audio = silentAudio(t, 5);
  withEnv(t, { ELEVENLABS_API_KEY: 'synthetic-el' });
  delete process.env.CLOUDFLARE_API_TOKEN;
  let calls = 0;
  t.mock.method(globalThis, 'fetch', async () => { calls++; return new Response(QUOTA, { status: 401 }); });
  await assert.rejects(transcription.transcribeWords(audio, { transcriber: 'elevenlabs', cloudflareKeychainItem: 'uxw-test-absent-item' }, { log: () => {} }), /ElevenLabs 401/);
  assert.equal(calls, 1);
});

test('other ElevenLabs failures do not fall back to Cloudflare', async (t) => {
  const audio = silentAudio(t, 5);
  withEnv(t, { ELEVENLABS_API_KEY: 'synthetic-el', CLOUDFLARE_API_TOKEN: 'synthetic-cf' });
  const urls = [];
  t.mock.method(globalThis, 'fetch', async (url) => { urls.push(String(url)); return new Response('{"detail":{"status":"invalid_api_key"}}', { status: 401 }); });
  await assert.rejects(transcription.transcribeWords(audio, { transcriber: 'elevenlabs' }, { log: () => {} }), /ElevenLabs 401/);
  assert.deepEqual(urls.filter((u) => u.includes('cloudflare')), []);
});

test('a failed Cloudflare fallback is not retried and ElevenLabs is not asked a second time', async (t) => {
  const audio = silentAudio(t, 5);
  withEnv(t, { ELEVENLABS_API_KEY: 'synthetic-el', CLOUDFLARE_API_TOKEN: 'synthetic-cf' });
  const urls = [];
  t.mock.method(globalThis, 'fetch', async (url) => {
    urls.push(String(url));
    return String(url).includes('elevenlabs') ? new Response(QUOTA, { status: 401 }) : new Response('boom', { status: 500 });
  });
  await assert.rejects(transcription.transcribe(audio, { transcriber: 'elevenlabs' }, { log: () => {} }), /Cloudflare 500/);
  assert.equal(urls.filter((u) => u.includes('elevenlabs')).length, 1);
  assert.equal(urls.filter((u) => u.includes('cloudflare')).length, 1);
});

test('transcribe() writes the provider that answered after a quota fallback', async (t) => {
  const audio = silentAudio(t, 5);
  withEnv(t, { ELEVENLABS_API_KEY: 'synthetic-el', CLOUDFLARE_API_TOKEN: 'synthetic-cf' });
  t.mock.method(globalThis, 'fetch', async (url) => (String(url).includes('elevenlabs')
    ? new Response(QUOTA, { status: 401 })
    : new Response(JSON.stringify({ success: true, result: { segments: [{ start: 0, end: 1, text: 'hello world' }] } }))));
  const srt = await transcription.transcribe(audio, { transcriber: 'elevenlabs' }, { log: () => {} });
  assert.match(fs.readFileSync(srt, 'utf8'), /hello world/);
  assert.equal(fs.readFileSync(path.join(path.dirname(audio), 'transcriber'), 'utf8').trim(), 'cloudflare');
});
