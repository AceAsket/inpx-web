const crypto = require('crypto');
const fs = require('fs-extra');
const path = require('path');
const utils = require('./utils');
const bookConverter = require('./BookConverter');
const bookNaming = require('./BookNaming');
const bookDownloadHeaders = require('./BookDownloadHeaders');
const profileGenreFilter = require('../../shared/ProfileGenreFilter');
const {deliverFile} = require('./RustHttpServer');

const RESUME_GRANT_TTL_MS = 30 * 60 * 1000;
const MAX_RESUME_GRANTS = 4096;
const SHELF_PAGE_SIZE = 100;

const SHARE_HTML_CSP = [
    "default-src 'none'",
    "img-src 'self' data:",
    "style-src 'unsafe-inline'",
    "base-uri 'none'",
    "form-action 'none'",
    "frame-ancestors 'none'",
].join('; ');

const SHARE_CSS = [
    ':root{--bg:#f4f5f7;--card:#ffffff;--text:#1b1f24;--muted:#5b6472;--border:rgba(27,31,36,.12);--accent:#1976d2;--chip:rgba(27,31,36,.06)}',
    '@media(prefers-color-scheme:dark){:root{--bg:#121417;--card:#1c2026;--text:#e8edf2;--muted:#9aa5b1;--border:rgba(255,255,255,.12);--accent:#4da3ff;--chip:rgba(255,255,255,.08)}}',
    '*{box-sizing:border-box}body{margin:0;padding:24px 16px;background:var(--bg);color:var(--text);font:15px/1.5 -apple-system,BlinkMacSystemFont,\'Segoe UI\',Roboto,sans-serif}',
    '.card{max-width:780px;margin:0 auto;padding:24px;background:var(--card);border:1px solid var(--border);border-radius:16px}',
    '.center{text-align:center}.eyebrow{font-size:12px;text-transform:uppercase;letter-spacing:.06em;color:var(--muted);margin-bottom:6px}',
    'h1{margin:0 0 8px;font-size:24px;line-height:1.25}.author{font-size:16px;color:var(--muted);margin-bottom:12px}.muted{color:var(--muted)}',
    '.book-hero{display:flex;gap:24px;align-items:flex-start;flex-wrap:wrap}',
    '.cover{width:170px;min-height:220px;max-height:260px;object-fit:cover;border-radius:10px;background:var(--chip);border:1px solid var(--border)}',
    '.book-body{flex:1;min-width:220px}.chips{display:flex;flex-wrap:wrap;gap:8px;margin:12px 0}',
    '.chip{font-size:12px;padding:3px 9px;border-radius:999px;background:var(--chip)}',
    '.actions{display:flex;flex-wrap:wrap;gap:10px;margin-top:16px}',
    '.btn{display:inline-flex;align-items:center;justify-content:center;padding:10px 16px;border-radius:10px;text-decoration:none;font-weight:600;color:var(--text);border:1px solid var(--border);background:var(--chip)}',
    '.btn.primary{background:var(--accent);color:#fff;border-color:transparent}.btn.small{padding:7px 12px;font-size:13px}',
    '.limits{margin-top:14px;font-size:12px;color:var(--muted)}.warn{color:#d32f2f;font-weight:600;margin-top:14px}',
    '.shelf-list{list-style:none;margin:18px 0 0;padding:0;display:flex;flex-direction:column;gap:10px}',
    '.shelf-item{display:flex;align-items:center;gap:12px;padding:10px;border:1px solid var(--border);border-radius:12px}',
    '.thumb{width:44px;height:62px;object-fit:cover;border-radius:6px;background:var(--chip);flex-shrink:0}',
    '.shelf-meta{flex:1;min-width:0}.item-title{font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}',
    '.item-sub{font-size:13px;color:var(--muted);overflow:hidden;text-overflow:ellipsis;white-space:nowrap}.shelf-action{flex-shrink:0}',
    '.pager{display:flex;justify-content:space-between;align-items:center;gap:12px;margin-top:16px}',
].join('');

function escapeHtml(value = '') {
    return String(value || '')
        .replace(/&/g, '&amp;')
        .replace(/</g, '&lt;')
        .replace(/>/g, '&gt;')
        .replace(/"/g, '&quot;')
        .replace(/'/g, '&#39;');
}

function formatSize(size = 0) {
    const n = Number(size) || 0;
    if (n <= 0) return '';
    if (n < 1024) return `${n} Б`;
    if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} КБ`;
    return `${(n / (1024 * 1024)).toFixed(2)} МБ`;
}

function formatAuthors(raw = '') {
    return String(raw || '').split(',').map(part => part.trim()).filter(Boolean).join(', ');
}

function applyShareHeaders(res, isHtml = false) {
    res.set('Cache-Control', 'private, no-store');
    res.set('X-Robots-Tag', 'noindex, nofollow');
    res.set('Referrer-Policy', 'no-referrer');
    res.set('X-Content-Type-Options', 'nosniff');
    if (isHtml) {
        res.set('Content-Security-Policy', SHARE_HTML_CSP);
    }
}

function sendShareError(res, status, message) {
    const safe = escapeHtml(message);
    applyShareHeaders(res, true);
    res.status(status).type('text/html; charset=utf-8').send(
        `<!doctype html><html lang="ru"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">`
        + `<meta name="robots" content="noindex,nofollow"><title>${safe}</title><style>${SHARE_CSS}</style></head>`
        + `<body><main class="card center"><h1>${status}</h1><p class="muted">${safe}</p></main></body></html>`
    );
}

function renderLimitsBadge(link) {
    const parts = [];
    if (link.expiresAt) {
        const short = String(link.expiresAt).slice(0, 16).replace('T', ' ');
        parts.push(`Действует до ${escapeHtml(short)} UTC`);
    }
    if (link.maxDownloads > 0) {
        const remaining = Math.max(0, link.maxDownloads - (Number(link.downloadCount) || 0));
        parts.push(`Осталось скачиваний: ${remaining} из ${link.maxDownloads}`);
    }
    return parts.length ? `<div class="limits">${parts.join(' · ')}</div>` : '';
}

function parseContinuationRange(req, fileSize = null) {
    const range = String(req.headers.range || '').trim();
    const match = /^bytes=(\d+)-(\d*)$/i.exec(range);
    if (!match) return null;
    const start = Number(match[1]);
    if (!Number.isSafeInteger(start) || start <= 0) return null;
    const hasEnd = match[2].length > 0;
    const rawEnd = hasEnd ? Number(match[2]) : null;
    if (hasEnd && (!Number.isSafeInteger(rawEnd) || rawEnd < start)) return null;
    if (fileSize === null) return {start, end: rawEnd};
    if (!Number.isSafeInteger(fileSize) || start >= fileSize) return null;
    const end = hasEnd ? Math.min(rawEnd, fileSize - 1) : (fileSize - 1);
    return end >= start ? {start, end} : null;
}

function fileVersionFromStat(stat) {
    if (!stat || !Number.isFinite(stat.size)) return '';
    const mtimeHex = Math.floor(stat.mtimeMs || 0).toString(16);
    const sizeHex = stat.size.toString(16);
    return `"${sizeHex}-${mtimeHex}"`;
}

function ifRangeAllowsPartial(req, stat, etag) {
    const raw = String(req.headers['if-range'] || '').trim();
    if (!raw) return true;
    // RFC 9110 §13.1.5: only a strong entity-tag or exact Last-Modified HTTP-date satisfies If-Range.
    if (raw.startsWith('"')) {
        return raw === etag;
    }
    if (raw.startsWith('W/')) {
        return false;
    }
    const parsed = Date.parse(raw);
    if (!Number.isFinite(parsed) || !stat) return false;
    return Math.floor((stat.mtimeMs || 0) / 1000) === Math.floor(parsed / 1000);
}

function pruneResumeGrants(grants, nowMs) {
    for (const [key, grant] of grants.entries()) {
        if (!grant || grant.expiresAt <= nowMs) grants.delete(key);
    }
}

function hasAnyActiveResumeGrant(grants, key, nowMs = Date.now()) {
    const grant = grants.get(key);
    if (!grant) return false;
    if (grant.expiresAt <= nowMs) {
        grants.delete(key);
        return false;
    }
    return true;
}

function authorizeResumeGrant(grants, key, version, nowMs = Date.now()) {
    const grant = grants.get(key);
    if (!grant) return false;
    if (grant.expiresAt <= nowMs) {
        grants.delete(key);
        return false;
    }
    if (!version || grant.version !== version) return false;
    grant.expiresAt = nowMs + RESUME_GRANT_TTL_MS;
    return true;
}

function recordResumeGrant(grants, key, version, nowMs = Date.now()) {
    if (grants.size >= MAX_RESUME_GRANTS) {
        pruneResumeGrants(grants, nowMs);
        while (grants.size >= MAX_RESUME_GRANTS) {
            const oldestKey = grants.keys().next().value;
            if (oldestKey === undefined) break;
            grants.delete(oldestKey);
        }
    }
    grants.set(key, {expiresAt: nowMs + RESUME_GRANT_TTL_MS, version: String(version || '')});
}

function register(app, config, webWorker, getBookDownloadMimeType, security = null) {
    if (!webWorker) return;
    const prefix = String(config.rootPathStatic || '').replace(/\/+$/, '');
    const baseRoute = `${prefix}/s`;
    const resumeGrants = new Map();

    const clientAddress = req => {
        if (security && typeof security.clientIp === 'function')
            return String(security.clientIp(req) || '');
        return String(req.ip || req.socket?.remoteAddress || '');
    };

    const resolveActive = async(token) => {
        const store = webWorker.getShareLinksStore();
        const link = await store.resolve(token);
        if (!link) return {error: [404, 'Ссылка не найдена или срок её действия истёк']};
        const owner = await webWorker.readingListStore.getExactProfileIdentity(link.ownerId);
        if (!owner || owner.blocked) return {error: [404, 'Ссылка больше недействительна']};
        const restriction = profileGenreFilter.normalizeFilter(owner.genreFilter, {isAdmin: !!owner.isAdmin});
        return {link, owner, restriction};
    };

    const resolveTargetUid = async(link, restriction, shelfBookUid = null) => {
        if (link.kind === 'book' && !shelfBookUid) {
            return {uid: link.targetId};
        }
        if (link.kind === 'shelf' && shelfBookUid) {
            const detail = await webWorker.getReadingList(link.ownerId, link.targetId);
            const allowed = (detail.books || []).some(book => (
                book._uid === shelfBookUid
                && !book.unavailable
                && profileGenreFilter.allowsBook(restriction, book)
            ));
            if (allowed) return {uid: shelfBookUid};
            return {error: [404, 'Книга не найдена на этой полке']};
        }
        return {error: [404, 'Ресурс не найден']};
    };

    const handleCover = async(req, res, shelfBookUid = null) => {
        try {
            const resolved = await resolveActive(req.params.token);
            if (resolved.error) return sendShareError(res, ...resolved.error);
            const target = await resolveTargetUid(resolved.link, resolved.restriction, shelfBookUid);
            if (target.error) return sendShareError(res, ...target.error);
            const book = await webWorker.getBookRecordByUid(target.uid);
            if (!book || !profileGenreFilter.allowsBook(resolved.restriction, book)) {
                return sendShareError(res, 404, 'Обложка недоступна');
            }
            const cover = await webWorker.getBookCover(book);
            if (!cover) return sendShareError(res, 404, 'Обложка недоступна');
            applyShareHeaders(res, false);
            res.type(cover.contentType).send(cover.data);
        } catch (e) {
            sendShareError(res, 404, 'Обложка недоступна');
        }
    };

    const handleDownload = async(req, res, shelfBookUid = null) => {
        try {
            const resolved = await resolveActive(req.params.token);
            if (resolved.error) return sendShareError(res, ...resolved.error);
            const {link, restriction} = resolved;
            const target = await resolveTargetUid(link, restriction, shelfBookUid);
            if (target.error) return sendShareError(res, ...target.error);
            const fileType = String(req.query.format || '').trim().toLowerCase();
            if (fileType && !/^[a-z0-9_-]+$/.test(fileType)) {
                return sendShareError(res, 400, 'Неподдерживаемый формат скачивания');
            }
            const grantKey = `${req.params.token}\0${target.uid}\0${fileType}\0${clientAddress(req)}`;
            const syntaxRange = parseContinuationRange(req);
            const mayResume = req.method === 'GET'
                && Boolean(syntaxRange)
                && hasAnyActiveResumeGrant(resumeGrants, grantKey);
            if (!mayResume && link.maxDownloads > 0 && link.downloadCount >= link.maxDownloads) {
                return sendShareError(res, 410, 'Лимит скачиваний по этой ссылке исчерпан');
            }
            const bookLink = await webWorker.getBookLink(target.uid, restriction);
            const fileName = String(bookLink.link || '').split('/').pop();
            if (!fileName || !/^[0-9a-f]+$/i.test(fileName)) {
                return sendShareError(res, 404, 'Книга недоступна для скачивания');
            }
            let bookFile = `${config.bookDir}/${fileName}`;
            const needsRaw = !req.acceptsEncodings('gzip') || !!fileType;
            const desc = await require('./BookFileCache').inspect(config.bookDir, fileName, {touch: true, probeRaw: needsRaw});
            if (!desc) return sendShareError(res, 404, 'Книга недоступна для скачивания');
            const book = await webWorker.getBookRecordByUid(target.uid) || {};
            let downFileName = bookNaming.filename(book, desc.downFileName, book.ext || path.extname(desc.downFileName).slice(1), config);
            let gzipped = true;
            if (needsRaw) {
                const rawFile = `${bookFile}.raw`;
                if (!desc.rawReady) await utils.ensureGunzipFile(bookFile, rawFile, desc.size);
                gzipped = false;
                if (!fileType || fileType === 'raw' || fileType === 'original') {
                    bookFile = rawFile;
                } else if (fileType === 'zip') {
                    const nameHash = crypto.createHash('sha256').update(downFileName).digest('hex').slice(0, 16);
                    bookFile += `.download-v3-${nameHash}.zip`;
                    await utils.ensureBookZipFile(rawFile, bookFile, downFileName);
                    downFileName += '.zip';
                } else if (bookConverter.canConvertTo(fileType)) {
                    const prepared = await bookConverter.prepareConvertedFile({
                        inputFile: rawFile,
                        cacheBasePath: bookFile,
                        format: fileType,
                        sourceFileName: downFileName,
                        downFileName,
                        book,
                        config,
                    });
                    bookFile = prepared.filePath;
                    downFileName = prepared.downloadName;
                } else {
                    return sendShareError(res, 404, 'Неподдерживаемый формат скачивания');
                }
            }
            let fileStat = null;
            try {
                fileStat = await fs.stat(bookFile);
            } catch (e) {
                return sendShareError(res, 404, 'Книга недоступна для скачивания');
            }
            const fileVersion = fileVersionFromStat(fileStat);
            const parsedRange = parseContinuationRange(req, fileStat.size);
            const authorizedResume = req.method === 'GET'
                && Boolean(parsedRange)
                && ifRangeAllowsPartial(req, fileStat, fileVersion)
                && authorizeResumeGrant(resumeGrants, grantKey, fileVersion);
            if (req.method === 'GET' && !authorizedResume) {
                const consumed = await webWorker.getShareLinksStore().consumeDownload(req.params.token);
                if (consumed.status === 'limit_reached') {
                    return sendShareError(res, 410, 'Лимит скачиваний по этой ссылке исчерпан');
                }
                if (consumed.status !== 'allowed') {
                    return sendShareError(res, 404, 'Ссылка больше недействительна');
                }
                recordResumeGrant(resumeGrants, grantKey, fileVersion);
            }
            applyShareHeaders(res, false);
            if (gzipped) res.set('Content-Encoding', 'gzip');
            res.set('Content-Disposition', bookDownloadHeaders.disposition(downFileName, {}));
            const mimeType = getBookDownloadMimeType(downFileName);
            if (mimeType) res.set('Content-Type', mimeType);
            if (authorizedResume) {
                const {start, end} = parsedRange;
                res.status(206);
                res.set('Accept-Ranges', 'bytes');
                res.set('Content-Range', `bytes ${start}-${end}/${fileStat.size}`);
                res.set('Content-Length', String(end - start + 1));
                res.set('ETag', fileVersion);
                res.set('Last-Modified', fileStat.mtime.toUTCString());
                const stream = fs.createReadStream(bookFile, {start, end});
                stream.on('error', () => {
                    if (!res.headersSent) sendShareError(res, 500, 'Книга недоступна для скачивания');
                    else res.destroy();
                });
                stream.pipe(res);
                return;
            }
            res.set('ETag', fileVersion);
            if (!deliverFile(req, res, 'book', bookFile)) {
                res.sendFile(bookFile, {etag: false});
            }
        } catch (e) {
            const status = e.message === profileGenreFilter.RESTRICTED_BOOK_ERROR ? 404 : 500;
            sendShareError(res, status, 'Книга недоступна для скачивания');
        }
    };

    app.get(`${baseRoute}/:token`, async(req, res) => {
        try {
            const resolved = await resolveActive(req.params.token);
            if (resolved.error) return sendShareError(res, ...resolved.error);
            const {link, restriction} = resolved;
            const baseUrl = `${baseRoute}/${encodeURIComponent(link.token)}`;
            const exhausted = link.maxDownloads > 0 && link.downloadCount >= link.maxDownloads;
            const limits = renderLimitsBadge(link);

            if (link.kind === 'book') {
                const rawBook = await webWorker.getBookRecordByUid(link.targetId);
                if (!rawBook || !profileGenreFilter.allowsBook(restriction, rawBook)) {
                    return sendShareError(res, 404, 'Книга больше недоступна в каталоге');
                }
                const overrideApplied = webWorker.applyMetadataOverridesToSearchResult
                    ? await webWorker.applyMetadataOverridesToSearchResult({found: [rawBook]})
                    : {found: [rawBook]};
                const book = (overrideApplied.found && overrideApplied.found[0]) || rawBook;
                const title = escapeHtml(book.title || link.title);
                const author = escapeHtml(formatAuthors(book.author));
                const ext = escapeHtml(String(book.ext || '').trim().toUpperCase());
                const size = escapeHtml(formatSize(book.size));
                const chips = [];
                if (book.series) {
                    const label = book.serno ? `${escapeHtml(book.series)} №${escapeHtml(book.serno)}` : escapeHtml(book.series);
                    chips.push(`<span class="chip">${label}</span>`);
                }
                if (ext) chips.push(`<span class="chip">${ext}</span>`);
                if (size) chips.push(`<span class="chip">${size}</span>`);
                if (book.lang) chips.push(`<span class="chip">${escapeHtml(book.lang)}</span>`);
                const actions = exhausted
                    ? '<p class="warn">Лимит скачиваний по этой ссылке исчерпан.</p>'
                    : `<div class="actions"><a class="btn primary" href="${escapeHtml(baseUrl)}/download">Скачать${ext ? ` (${ext})` : ''}</a></div>`;
                applyShareHeaders(res, true);
                res.type('text/html; charset=utf-8').send(
                    `<!doctype html><html lang="ru"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">`
                    + `<meta name="robots" content="noindex,nofollow"><title>${title} — Общая ссылка</title><style>${SHARE_CSS}</style></head>`
                    + `<body><main class="card"><div class="book-hero"><img class="cover" src="${escapeHtml(baseUrl)}/cover" alt="">`
                    + `<div class="book-body"><div class="eyebrow">Общая ссылка на книгу</div><h1>${title}</h1>`
                    + `${author ? `<div class="author">${author}</div>` : ''}<div class="chips">${chips.join('')}</div>${actions}${limits}</div></div></main></body></html>`
                );
                return;
            }

            const detail = await webWorker.getReadingList(link.ownerId, link.targetId);
            const allBooks = (detail.books || [])
                .filter(book => !book.unavailable && profileGenreFilter.allowsBook(restriction, book));
            const rawOffset = Number.parseInt(String(req.query.offset || '0'), 10);
            const offset = Number.isFinite(rawOffset) && rawOffset > 0 ? Math.min(rawOffset, allBooks.length) : 0;
            const slice = allBooks.slice(offset, offset + SHELF_PAGE_SIZE);
            const overrideApplied = slice.length && webWorker.applyMetadataOverridesToSearchResult
                ? await webWorker.applyMetadataOverridesToSearchResult({found: slice})
                : {found: slice};
            const books = overrideApplied.found || slice;
            const shelfName = escapeHtml(detail.list?.name || link.title);
            const rows = books.map(book => {
                const encodedUid = encodeURIComponent(book._uid);
                const title = escapeHtml(book.title || 'Без названия');
                const author = escapeHtml(formatAuthors(book.author));
                const ext = escapeHtml(String(book.ext || '').trim().toUpperCase());
                const size = escapeHtml(formatSize(book.size));
                const action = exhausted
                    ? '<span class="muted">Лимит исчерпан</span>'
                    : `<a class="btn primary small" href="${escapeHtml(baseUrl)}/book/${encodedUid}/download">Скачать</a>`;
                return `<li class="shelf-item"><img class="thumb" src="${escapeHtml(baseUrl)}/book/${encodedUid}/cover" alt="" loading="lazy">`
                    + `<div class="shelf-meta"><div class="item-title">${title}</div>`
                    + `<div class="item-sub">${author}${ext ? ` · ${ext}` : ''}${size ? ` · ${size}` : ''}</div></div>`
                    + `<div class="shelf-action">${action}</div></li>`;
            }).join('') || '<li class="muted">На полке пока нет доступных книг.</li>';

            const prevLink = offset > 0
                ? `<a class="btn small" href="${escapeHtml(baseUrl)}?offset=${Math.max(0, offset - SHELF_PAGE_SIZE)}">← Назад</a>`
                : '<span></span>';
            const nextOffset = offset + SHELF_PAGE_SIZE;
            const nextLink = nextOffset < allBooks.length
                ? `<a class="btn small" href="${escapeHtml(baseUrl)}?offset=${nextOffset}">Дальше →</a>`
                : '<span></span>';
            const pager = (offset > 0 || nextOffset < allBooks.length)
                ? `<nav class="pager">${prevLink}<span class="muted">${offset + 1}–${Math.min(nextOffset, allBooks.length)} из ${allBooks.length}</span>${nextLink}</nav>`
                : '';

            applyShareHeaders(res, true);
            res.type('text/html; charset=utf-8').send(
                `<!doctype html><html lang="ru"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">`
                + `<meta name="robots" content="noindex,nofollow"><title>${shelfName} — Общая полка</title><style>${SHARE_CSS}</style></head>`
                + `<body><main class="card"><div class="eyebrow">Общая полка · книг: ${allBooks.length}</div><h1>${shelfName}</h1>`
                + `${limits}<ul class="shelf-list">${rows}</ul>${pager}</main></body></html>`
            );
        } catch (e) {
            sendShareError(res, 404, 'Ссылка не найдена');
        }
    });

    app.get(`${baseRoute}/:token/cover`, async(req, res) => handleCover(req, res, null));
    app.get(`${baseRoute}/:token/download`, async(req, res) => handleDownload(req, res, null));
    app.get(`${baseRoute}/:token/book/:bookUid/cover`, async(req, res) => handleCover(req, res, req.params.bookUid));
    app.get(`${baseRoute}/:token/book/:bookUid/download`, async(req, res) => handleDownload(req, res, req.params.bookUid));
}

module.exports = {register};
