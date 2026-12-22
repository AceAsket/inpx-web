const crypto = require('crypto');
const path = require('path');
const fs = require('fs-extra');
const axios = require('axios');
const {pipeline} = require('stream/promises');
const {Transform} = require('stream');
const Fb2Parser = require('./fb2/Fb2Parser');
const he = require('he');
const {normalizeSpeechOptions, hasSpeechOptions} = require('../../shared/speechOptions');
const {MemoryCache} = require('./MemoryCache');

const speakers = ['aidar', 'baya', 'kseniya', 'xenia', 'eugene'];
const defaultModel = 'v5_6_ru';
const maxTextLength = 3000000;
const tokenLifetime = 24 * 60 * 60 * 1000;
const chapterLimit = 6000;
const voiceSample = 'Откройте книгу и устройтесь поудобнее. За окном тихо шумел дождь, а в комнате было тепло и спокойно. Каждая новая история — это путешествие. Послушайте мой голос и выберите удобную скорость чтения.';

function speechEngineId(data) {
    const id = data?.cacheIdentity ?? '';
    if (typeof id !== 'string' || !/^[a-zA-Z0-9:._-]{0,120}$/.test(id)) throw new Error('Некорректная версия сервиса Silero.');
    return id;
}

function splitSpeechText(text, limit = chapterLimit) {
    const parts = [];
    while (text.length > limit) {
        const prefix = text.slice(0, limit);
        let cut = prefix.lastIndexOf('\n\n');
        if (cut < limit / 2) {
            const ends = [...prefix.matchAll(/[.!?…](?:["»])?\s+/g)];
            cut = ends.length ? ends[ends.length - 1].index + ends[ends.length - 1][0].length : prefix.lastIndexOf(' ');
        }
        if (cut < 1) cut = limit;
        // Avoid splitting a UTF-16 surrogate pair in unusual book text.
        if (/[\uD800-\uDBFF]/.test(text[cut - 1])) cut--;
        parts.push(text.slice(0, cut).trim());
        text = text.slice(cut).trim();
    }
    if (text) parts.push(text);
    return parts;
}

function extractSpeechChapters(rawNodes, limit = chapterLimit) {
    // Keep the whole-book validation and exclusion rules shared with extraction.
    extractSpeechText(rawNodes);
    const parser = new Fb2Parser(rawNodes);
    const units = [];
    function extract(nodes) {
        return extractSpeechText([[1, 'FictionBook', [], [[1, 'body', [], nodes]]]]);
    }
    function walk(nodes, inheritedTitle = '') {
        let buffered = [];
        const titleNode = nodes.find(node => node[0] === 1 && node[1] === 'title');
        let title = inheritedTitle;
        if (titleNode) {
            try { title = extract([titleNode]).replace(/\s+/g, ' ').trim(); } catch { /* Empty title. */ }
        }
        const flush = () => {
            if (!buffered.length) return;
            try { units.push({title, text: extract(buffered), headingOnly: buffered.every(node => node[0] !== 1 || ['title', 'image', 'empty-line'].includes(node[1]))}); }
            catch (error) { if (!error.message.includes('нет текста')) throw error; }
            buffered = [];
        };
        for (const node of nodes) {
            if (node[0] === 1 && node[1] === 'section') { flush(); walk(node[3] || [], title); }
            else buffered.push(node);
        }
        flush();
    }
    for (const body of parser.$$array('/body')) {
        const node = body.rawNodes[0];
        if (String(new Map(node[2] || []).get('name') || '').toLowerCase() !== 'notes') walk(node[3] || []);
    }
    const chapters = [];
    let heading = '';
    for (const unit of units) {
        if (unit.headingOnly) { heading += `${unit.text}\n\n`; continue; }
        const source = heading + unit.text;
        const parts = splitSpeechText(source, limit);
        heading = '';
        const title = unit.title || `Глава ${chapters.length + 1}`;
        let offset = 0;
        for (const [part, text] of parts.entries()) {
            offset = source.indexOf(text, offset) + text.length;
            chapters.push({index: chapters.length, title: parts.length > 1 ? `${title} · часть ${part + 1}/${parts.length}` : title, text,
                chapterEnd: part === parts.length - 1, paragraphEnd: /^\s*\n\s*\n/.test(source.slice(offset))});
        }
    }
    if (heading.trim()) {
        const parts = splitSpeechText(heading.trim(), limit);
        for (const [index, text] of parts.entries()) chapters.push({index: chapters.length, title: 'Заключение', text, chapterEnd: index === parts.length - 1});
    }
    return chapters;
}

// Extract prose from FB2, without the description, binaries or footnote bodies.
function extractSpeechText(rawNodes) {
    const parser = new Fb2Parser(rawNodes);
    const paragraphs = [];
    function text(nodes) {
        return (nodes || []).map(node => {
            if (node[0] === 2) return he.decode(String(node[1] || ''));
            if (node[0] === 3) return String(node[1] || '');
            if (node[0] !== 1) return '';
            if (node[1] === 'a' && new Map(node[2] || []).get('type') === 'note') return '';
            if (node[1] === 'image' || node[1] === 'binary') return '';
            return text(node[3]);
        }).join('');
    }
    function walk(nodes) {
        for (const node of nodes || []) {
            if (node[0] !== 1) continue;
            if (['p', 'v', 'subtitle', 'text-author'].includes(node[1])) {
                const value = text(node[3]).replace(/\s+/g, ' ').trim();
                if (value) paragraphs.push(value);
            } else if (!['image', 'binary'].includes(node[1])) walk(node[3]);
        }
    }
    for (const body of parser.$$array('/body')) {
        const attrs = new Map(body.rawNodes[0][2] || []);
        if (String(attrs.get('name') || '').toLowerCase() !== 'notes') walk(body.rawNodes[0][3]);
    }
    const result = paragraphs.join('\n\n');
    if (!result) throw new Error('В книге нет текста для озвучки. Поддерживается FB2.');
    if (result.length > maxTextLength) throw new Error('Текст книги слишком большой для озвучки (лимит 3 млн символов).');
    return result;
}

class ReaderSpeech {
    constructor(config, transport = axios) {
        this.config = config;
        this.transport = transport;
        this.jobs = new Map();
        this.pending = new Map();
        this.consumers = new Map();
        this.queue = [];
        this.running = false;
        this.secret = crypto.randomBytes(32);
        this.directory = path.resolve(config.dataDir, 'speech');
        // Only immutable document data is shared; users, consumers and jobs stay separate.
        this.partsCache = new MemoryCache({bytes:12 * 1024 ** 2, entries:16, ttl:15 * 60 * 1000});
        this.planCache = new MemoryCache({bytes:4 * 1024 ** 2, entries:16, ttl:15 * 60 * 1000});
        this.documentIds = new WeakMap(); this.nextDocumentId = 0;
    }

    get enabled() { return Boolean(this.config.ttsEnabled && this.config.ttsUrl); }
    get cacheLimit() { return Math.max(64, Number(this.config.ttsCacheSizeMb) || 4096) * 1024 * 1024; }

    async engineIdentity() {
        if (!this.transport.get) return ''; // Minimal injected transports used by tests.
        if (this.engineRequest) return this.engineRequest;
        const request = this.transport.get(`${this.config.ttsUrl.replace(/\/$/, '')}/health`, {timeout: 5000, maxRedirects: 0,
            headers: this.config.ttsApiKey ? {'Authorization': `Bearer ${this.config.ttsApiKey}`} : {}})
            .then(response => speechEngineId(response.data)).catch(error => {
                if (error.response?.status === 404) return ''; // Compatibility with older services.
                throw new Error('Не удалось проверить сервис Silero. Проверьте контейнер озвучки.');
            });
        this.engineRequest = request;
        try { return await request; } finally { if (this.engineRequest === request) this.engineRequest = null; }
    }

    async prepare(userId, bookUid, bookInfo, speaker = 'xenia', options, consumerId) {
        if (!this.enabled) throw new Error('Серверная озвучка не настроена.');
        if (!speakers.includes(speaker)) throw new Error('Неизвестный голос Silero.');
        if (!bookInfo || !bookInfo.fb2) throw new Error('Озвучка доступна для книг FB2.');
        const text = this.parts(bookInfo, 'book')[0].text;
        options = normalizeSpeechOptions(options);
        return this.prepareText(userId, bookUid, text, speaker, false, options,
            hasSpeechOptions(options) ? this.parts(bookInfo, 'chapters') : undefined, consumerId);
    }

    documentKey(bookInfo, mode) {
        let version = bookInfo.contentVersion;
        if (!version) {
            if (!this.documentIds.has(bookInfo.fb2)) this.documentIds.set(bookInfo.fb2, ++this.nextDocumentId);
            version = `object:${this.documentIds.get(bookInfo.fb2)}`;
        }
        return JSON.stringify(['speech-parts-v1', version, mode]);
    }

    parts(bookInfo, mode = 'chapters') {
        if (!this.enabled) throw new Error('Серверная озвучка не настроена.');
        if (!bookInfo || !bookInfo.fb2) throw new Error('Озвучка доступна для книг FB2.');
        if (!['book', 'online', 'chapters'].includes(mode)) throw new Error('Неизвестный режим озвучки.');
        const key = this.documentKey(bookInfo, mode);
        const cached = this.partsCache.get(key);
        if (cached) return cached;
        const parts = mode === 'book' ? [{index:0, title:'Вся книга', text:extractSpeechText(bookInfo.fb2)}]
            : extractSpeechChapters(bookInfo.fb2, mode === 'online' ? 700 : chapterLimit);
        for (const part of parts) Object.freeze(part);
        Object.freeze(parts);
        this.partsCache.set(key, parts);
        return parts;
    }

    async plan(bookInfo, mode, anchor = null) {
        const parts = this.parts(bookInfo, mode);
        const startChapter = anchor ? require('../../shared/SpeechAnchor').locate(parts,anchor) : null;
        const planKey = this.documentKey(bookInfo, mode);
        let publicChapters = this.planCache.get(planKey);
        if (!publicChapters) {
            let sourceOffset = 0;
            publicChapters = parts.map(({index, title, text, chapterEnd}) => {
                const result = {index,title,characters:text.length,chapterEnd:chapterEnd !== false,
                    anchor:{textSnippet:text.replace(/\s+/g,' ').trim().slice(0,180),textOffset:-1,sourceOffset}};
                sourceOffset += require('../../shared/SpeechAnchor').key(text).length;
                return result;
            });
            this.planCache.set(planKey, publicChapters);
        }
        const chapters = publicChapters.map(chapter => ({...chapter, anchor:{...chapter.anchor}}));
        const characters = chapters.reduce((sum, part) => sum + part.characters, 0);
        let estimate, engineId = '';
        try {
            const response = await this.transport.get(`${this.config.ttsUrl.replace(/\/$/, '')}/estimate`, {
                timeout: 5000, maxRedirects: 0,
                headers: this.config.ttsApiKey ? {'Authorization': `Bearer ${this.config.ttsApiKey}`} : {},
            });
            const data = response.data || {};
            engineId = speechEngineId(data);
            if (Number.isFinite(Number(data.charactersPerSecond)) && Number(data.charactersPerSecond) > 0) estimate = {
                charactersPerSecond: Number(data.charactersPerSecond), warmupSeconds: Math.max(0, Number(data.warmupSeconds) || 0),
                measured: data.measured === true,
            };
        } catch { /* Older/offline services cannot estimate; preparation reports the actual error. */ }
        const queuedCharacters = Array.from(this.jobs.values()).filter(job => ['queued', 'generating'].includes(job.state))
            .reduce((sum, job) => sum + Math.max(0, job.characters - (job.processedCharacters || 0)), 0);
        return {chapters, characters, startChapter, engineId, estimate: estimate ? {
            charactersPerSecond: estimate.charactersPerSecond, warmupSeconds: estimate.warmupSeconds,
            firstSeconds: Math.ceil(chapters[0].characters / estimate.charactersPerSecond + estimate.warmupSeconds),
            totalSeconds: Math.ceil(characters / estimate.charactersPerSecond + estimate.warmupSeconds),
            queueSeconds: Math.ceil(queuedCharacters / estimate.charactersPerSecond), measured: estimate.measured,
        } : null};
    }

    async preparePart(userId, bookUid, bookInfo, speaker, mode, chapterIndex, options, consumerId) {
        const chapters = this.parts(bookInfo, mode);
        if (!Number.isInteger(chapterIndex) || chapterIndex < 0 || chapterIndex >= chapters.length)
            throw new Error('Глава озвучки не найдена.');
        const chapter = chapters[chapterIndex];
        options = normalizeSpeechOptions(options);
        const segments = hasSpeechOptions(options) ? mode === 'book' ? this.parts(bookInfo, 'chapters') : [chapter] : undefined;
        return this.prepareText(userId, mode === 'book' ? bookUid : `${bookUid}:${mode}:${chapterIndex}`, chapter.text, speaker, false, options, segments, consumerId);
    }

    async preview(userId, speaker, options, sampleText, consumerId) {
        const text = sampleText === undefined ? voiceSample : sampleText;
        if (typeof text !== 'string' || !text.trim() || text.length > 500 || !/[а-яё]/i.test(text))
            throw new Error('Для пробы введите русский текст, до 500 символов.');
        options = normalizeSpeechOptions(options);
        return this.prepareText(userId, 'voice-preview-v1', text.trim(), speaker, true, options,
            hasSpeechOptions(options) ? [{text: text.trim(), chapterEnd: true}] : undefined, consumerId);
    }

    consumer(userId, consumerId) {
        if (consumerId === undefined) return null; // Legacy clients retain their shared preparation.
        if (typeof consumerId !== 'string' || !/^[a-zA-Z0-9_-]{16,128}$/.test(consumerId)) throw new Error('Некорректный идентификатор озвучки.');
        const key = JSON.stringify([userId, consumerId]);
        const now = Date.now();
        for (const [id, value] of this.consumers) {
            if (now - value.touched > 10 * 60 * 1000 && !value.jobs.some(job => ['queued','generating'].includes(job.state))) this.consumers.delete(id);
        }
        if (!this.consumers.has(key)) {
            if (this.consumers.size >= 4096) throw new Error('Слишком много запросов озвучки. Повторите позже.');
            this.consumers.set(key, {key, cancelled:false, touched:now, jobs:[]});
        }
        const result = this.consumers.get(key);
        result.touched = now;
        return result;
    }

    cancel(userId, consumerId) {
        const consumer = this.consumer(userId, consumerId);
        if (!consumer) throw new Error('Не указан идентификатор озвучки.');
        consumer.cancelled = true; // Also covers cancellation while book/engine metadata is loading.
        for (const job of consumer.jobs) {
            job.consumers.delete(consumer.key);
            if (!job.consumers.size && ['queued','generating'].includes(job.state)) {
                job.state = 'cancelled';
                this.queue = this.queue.filter(value => value !== job);
                if (job.attemptId) {
                    // Wait for the response to release the worker. Older Silero containers may
                    // lack cancellation; never start another synthesis over their running one.
                    this.transport.post(`${this.config.ttsUrl.replace(/\/$/, '')}/jobs/${job.attemptId}/cancel`, null, {
                        timeout:5000, maxRedirects:0,
                        headers:this.config.ttsApiKey ? {'Authorization':`Bearer ${this.config.ttsApiKey}`} : {},
                    }).catch(() => {});
                } else { job.text = ''; job.segments = undefined; job.options = undefined; }
            }
        }
        consumer.jobs = [];
        return {state:'cancelled'};
    }

    async prepareText(userId, bookUid, text, speaker, priority = false, options, segments, consumerId) {
        const consumer = this.consumer(userId, consumerId);
        if (consumer?.cancelled) return {state:'cancelled'};
        if (!this.enabled) throw new Error('Серверная озвучка не настроена.');
        if (!speakers.includes(speaker)) throw new Error('Неизвестный голос Silero.');
        options = normalizeSpeechOptions(options);
        const custom = hasSpeechOptions(options);
        const engineId = await this.engineIdentity();
        if (consumer?.cancelled) return {state:'cancelled'};
        const cacheKey = [
            'silero-mp3-v1', this.config.ttsModel || defaultModel, speaker, bookUid, text,
        ];
        if (custom) cacheKey.push('speech-options-v1', options, segments);
        if (engineId) cacheKey.push('speech-engine-v1', engineId);
        const id = crypto.createHash('sha256').update(JSON.stringify(cacheKey)).digest('hex');
        // The lock also covers the async cache lookup: concurrent clicks enqueue once.
        if (!this.pending.has(id)) {
            const preparation = this.prepareJob(id, text, speaker, priority, custom ? options : undefined, custom ? segments : undefined, engineId);
            this.pending.set(id, preparation);
            preparation.finally(() => this.pending.delete(id)).catch(() => {});
        }
        const job = await this.pending.get(id);
        job.users.add(userId);
        const key = consumer?.key || JSON.stringify([userId, 'legacy']);
        job.consumers.add(key);
        if (consumer && !consumer.jobs.includes(job)) {
            consumer.jobs = consumer.jobs.filter(value => ['queued','generating'].includes(value.state));
            consumer.jobs.push(job);
        }
        if (consumer?.cancelled) { this.cancel(userId, consumerId); return {state:'cancelled'}; }
        return this.describe(job);
    }

    async prepareJob(id, text, speaker, priority = false, options, segments, engineId = '') {
        const existing = this.jobs.get(id);
        if (existing?.state === 'cancelled' && existing.completion) await existing.completion;
        if (existing && !['error','cancelled'].includes(existing.state) && (existing.state !== 'ready' || await fs.pathExists(existing.file))) return existing;
        await fs.ensureDir(this.directory);
        const file = path.join(this.directory, `${id}.mp3`);
        const cached = await fs.pathExists(file);
        if (!cached && this.queue.length + Number(this.running) >= 8)
            throw new Error('Очередь озвучки заполнена. Повторите позже.');
        // Bound retained status records independently from the on-disk cache.
        for (const [key, value] of this.jobs) {
            if (this.jobs.size < 128) break;
            if (['ready','error','cancelled'].includes(value.state)) this.jobs.delete(key);
        }
        const job = {id, file, speaker, text: cached ? '' : text, characters: text.length, processedCharacters: cached ? text.length : 0,
            options, engineId, segments: cached ? undefined : segments, state: cached ? 'ready' : 'queued', users: new Set(), consumers:new Set(), error: ''};
        this.jobs.set(id, job);
        if (cached) await fs.utimes(file, new Date(), new Date());
        else {
            if (priority) this.queue.unshift(job);
            else this.queue.push(job);
            this.drain();
        }
        return job;
    }

    onBookReady(id, owner, notify) {
        const job = this.jobs.get(id);
        if (!job?.users.has(owner)) return;
        job.noticeOwners ||= new Set();
        if (job.noticeOwners.has(owner)) return;
        job.noticeOwners.add(owner);
        if (job.state === 'ready') void notify();
        else if (['queued','generating'].includes(job.state)) (job.readyNotices ||= []).push(notify);
    }

    status(userId, id) {
        const job = this.jobs.get(String(id));
        if (!job || !job.users.has(userId)) throw new Error('Задание озвучки не найдено.');
        return this.describe(job);
    }

    signature(id, expires) {
        return crypto.createHmac('sha256', this.secret).update(`${id}:${expires}`).digest('hex');
    }

    describe(job) {
        const result = {id: job.id, state: job.state, error: job.error, speaker: job.speaker, engineId: job.engineId};
        result.progress = job.state === 'ready' ? 1 : Math.min(0.99, (job.processedCharacters || 0) / Math.max(1, job.characters));
        result.remainingSeconds = job.remainingSeconds ?? null;
        result.phase = job.phase || '';
        result.queuePosition = job.state === 'queued' ? this.queue.indexOf(job) + Number(this.running) : 0;
        if (job.state === 'ready') {
            const expires = Date.now() + tokenLifetime;
            const root = String(this.config.rootPathStatic || '').replace(/\/$/, '');
            result.url = `${root}/reader-audio/${job.id}.mp3?access=${expires}.${this.signature(job.id, expires)}`;
        }
        return result;
    }

    async authorizedFile(id, access) {
        if (!this.enabled || !/^[a-f0-9]{64}$/.test(id)) return null;
        const match = /^(\d{13})\.([a-f0-9]{64})$/.exec(String(access || ''));
        if (!match || Number(match[1]) < Date.now() || Number(match[1]) > Date.now() + tokenLifetime) return null;
        const expected = Buffer.from(this.signature(id, match[1]), 'hex');
        if (!crypto.timingSafeEqual(expected, Buffer.from(match[2], 'hex'))) return null;
        const file = path.join(this.directory, `${id}.mp3`);
        if (!await fs.pathExists(file)) return null;
        await fs.utimes(file, new Date(), new Date());
        return file;
    }

    async cleanCache(target = this.cacheLimit) {
        const files = [];
        let size = 0;
        for (const name of await fs.readdir(this.directory)) {
            if (!/^[a-f0-9]{64}\.mp3$/.test(name)) continue;
            const file = path.join(this.directory, name);
            const stat = await fs.stat(file);
            size += stat.size;
            files.push({file, stat});
        }
        files.sort((a, b) => a.stat.mtimeMs - b.stat.mtimeMs);
        for (const entry of files) {
            if (size <= target) break;
            // Preserve recently served files while the browser may issue range requests.
            if (Date.now() - entry.stat.mtimeMs < tokenLifetime) continue;
            await fs.remove(entry.file);
            size -= entry.stat.size;
        }
        return size;
    }

    async drain() {
        if (this.running) return;
        this.running = true;
        try {
            while (this.queue.length) {
                const job = this.queue.shift();
                const temp = `${job.file}.partial`;
                let response;
                let progressTimer;
                let finished = false;
                let complete;
                job.completion = new Promise(resolve => { complete = resolve; });
                try {
                    if (!this.enabled) throw new Error('Озвучка выключена в настройках.');
                    if (await this.cleanCache(this.cacheLimit * 0.8) >= this.cacheLimit)
                        throw new Error('Кэш озвучки заполнен. Увеличьте INPX_TTS_CACHE_SIZE_MB или повторите позже.');
                    if (job.state === 'cancelled') continue;
                    job.state = 'generating';
                    job.attemptId = crypto.randomBytes(32).toString('hex');
                    const progressUrl = `${this.config.ttsUrl.replace(/\/$/, '')}/jobs/${job.attemptId}`;
                    const trackProgress = async() => {
                        if (job.state === 'cancelled') return;
                        try {
                            const status = await this.transport.get(progressUrl, {timeout: 3000, maxRedirects: 0,
                                headers: this.config.ttsApiKey ? {'Authorization': `Bearer ${this.config.ttsApiKey}`} : {}});
                            if (!finished) {
                                job.phase = String(status.data.state || '');
                                job.processedCharacters = Math.min(job.characters, Math.round(job.characters * Math.max(0, Math.min(1, Number(status.data.progress) || 0))));
                                job.remainingSeconds = Number.isFinite(status.data.remainingSeconds) ? Math.max(0, status.data.remainingSeconds) : null;
                            }
                        } catch { /* Progress is optional for old services. */ }
                        if (!finished && job.state !== 'cancelled') progressTimer = setTimeout(trackProgress, 2000);
                    };
                    progressTimer = setTimeout(trackProgress, 1000);
                    response = await this.transport.post(`${this.config.ttsUrl.replace(/\/$/, '')}/synthesize`, {
                        text: job.text, speaker: job.speaker, model: this.config.ttsModel || defaultModel, requestId: job.attemptId,
                        ...(job.options ? {options: job.options, segments: job.segments?.map(({text, chapterEnd, paragraphEnd}) => ({text, chapterEnd, paragraphEnd}))} : {}),
                    }, {
                        responseType: 'stream', timeout: Number(this.config.ttsTimeoutMs) || 3600000,
                        maxRedirects: 0, maxBodyLength: 16 * 1024 * 1024,
                        headers: this.config.ttsApiKey ? {'Authorization': `Bearer ${this.config.ttsApiKey}`} : {},
                    });
                    if (job.state === 'cancelled') { response.data.destroy(); continue; }
                    const actualEngine = response.headers['x-inpx-speech-engine'];
                    if ((job.engineId || actualEngine) && actualEngine !== (job.engineId || 'builtin'))
                        throw new Error('Способ расстановки ударений изменился. Повторите подготовку аудио.');
                    if (job.options && response.headers['x-inpx-speech-options'] !== '1')
                        throw new Error('Обновите контейнер Silero: он не поддерживает настройки озвучки.');
                    if (!String(response.headers['content-type'] || '').startsWith('audio/mpeg'))
                        throw new Error('Silero вернул некорректный аудиофайл.');
                    let bytes = 0;
                    const maximum = this.cacheLimit - await this.cleanCache();
                    const limiter = new Transform({transform(chunk, encoding, callback) {
                        if (job.state === 'cancelled') return callback(new Error('Озвучка отменена.'));
                        bytes += chunk.length;
                        callback(bytes > maximum ? new Error('Недостаточно места в кэше озвучки.') : null, chunk);
                    }});
                    await pipeline(response.data, limiter, fs.createWriteStream(temp));
                    if (job.state === 'cancelled') { await fs.remove(temp); continue; }
                    if (!bytes) throw new Error('Silero вернул пустой аудиофайл.');
                    await fs.move(temp, job.file, {overwrite: true});
                    if (job.state === 'cancelled') { await fs.remove(job.file); continue; }
                    job.state = 'ready';
                    for (const notify of job.readyNotices || []) void notify();
                } catch (error) {
                    if (response && response.data) response.data.destroy();
                    if (error.response && error.response.data && error.response.data.destroy) error.response.data.destroy();
                    await fs.remove(temp).catch(() => {});
                    if (job.state !== 'cancelled') { job.state = 'error';
                    job.error = error.code === 'ECONNREFUSED' || error.code === 'ENOTFOUND'
                        ? 'Сервис Silero недоступен. Проверьте контейнер озвучки.'
                        : error.code === 'ECONNABORTED' ? 'Истекло время подготовки аудио.' : error.response
                            ? `Ошибка сервиса Silero (HTTP ${error.response.status}). Проверьте его журнал.` : error.message; }
                } finally { delete job.readyNotices; finished = true; clearTimeout(progressTimer); job.text = ''; job.segments = undefined; job.options = undefined; complete(); job.completion = null; }
            }
        } finally { this.running = false; }
    }
}

let instance;
function getReaderSpeech(config) {
    if (!instance) instance = new ReaderSpeech(config);
    return instance;
}

function registerSpeechRoute(app, config, speech = null) {
    const root = String(config.rootPathStatic || '').replace(/\/$/, '');
    app.get(`${root}/reader-audio/:fileName`, async(req, res, next) => {
        try {
            if (!config.ttsEnabled || !config.ttsUrl) return res.sendStatus(404);
            const match = /^([a-f0-9]{64})\.mp3$/.exec(req.params.fileName);
            const file = match && await (speech || getReaderSpeech(config)).authorizedFile(match[1], req.query.access);
            if (!file) return res.sendStatus(404);
            res.set('Cache-Control', 'private, no-store');
            res.type('audio/mpeg');
            res.sendFile(file);
        } catch (error) { next(error); }
    });
}

module.exports = {ReaderSpeech, getReaderSpeech, extractSpeechText, extractSpeechChapters, splitSpeechText, speakers, registerSpeechRoute};
