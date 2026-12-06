const crypto = require('crypto');
const fs = require('fs-extra');
const path = require('path');
const {writeFileAtomic} = require('./FilePersistence');

const MAX_LINKS_PER_OWNER = 50;
const MAX_TTL_HOURS = 24 * 365;
const MAX_DOWNLOADS_LIMIT = 1000;

function validToken(token = '') {
    const raw = String(token || '');
    return raw.length >= 24 && raw.length <= 128 && /^[A-Za-z0-9_-]+$/.test(raw);
}

function timingSafeEqualString(left = '', right = '') {
    const a = Buffer.from(String(left || ''));
    const b = Buffer.from(String(right || ''));
    return a.length === b.length && crypto.timingSafeEqual(a, b);
}

function isExpired(link, nowMs) {
    if (!link || !link.expiresAt) return false;
    const deadline = Date.parse(link.expiresAt);
    return !Number.isFinite(deadline) || deadline <= nowMs;
}

function serializeLink(link, prefix = '') {
    const root = String(prefix || '').replace(/\/+$/, '');
    return {
        ...link,
        url: `${root}/s/${link.token}`,
    };
}

class ShareLinksStore {
    constructor(dataDir) {
        this.filePath = path.join(String(dataDir || ''), 'share-links.json');
        this.queue = Promise.resolve();
    }

    withLock(task) {
        const next = this.queue.then(task, task);
        this.queue = next.catch(() => {});
        return next;
    }

    async loadPruned(nowMs = Date.now()) {
        if (!await fs.pathExists(this.filePath)) {
            return {store: {version: 1, links: []}, pruned: false};
        }
        let parsed;
        try {
            parsed = await fs.readJson(this.filePath);
        } catch (e) {
            parsed = {version: 1, links: []};
        }
        const links = Array.isArray(parsed?.links) ? parsed.links : [];
        const active = links.filter(link => link && typeof link === 'object' && !isExpired(link, nowMs));
        return {
            store: {version: 1, links: active},
            pruned: active.length !== links.length,
        };
    }

    async saveLocked(store) {
        await fs.ensureDir(path.dirname(this.filePath));
        await writeFileAtomic(this.filePath, JSON.stringify({version: 1, links: store.links}), {encoding: 'utf8'});
        if (process.platform !== 'win32') {
            await fs.chmod(this.filePath, 0o600).catch(() => {});
        }
    }

    async list(ownerId, isAdmin = false, includeAll = false, prefix = '') {
        return await this.withLock(async() => {
            const {store, pruned} = await this.loadPruned(Date.now());
            if (pruned) await this.saveLocked(store);
            const filtered = store.links
                .filter(link => (isAdmin && includeAll) || link.ownerId === ownerId)
                .sort((a, b) => String(b.createdAt || '').localeCompare(String(a.createdAt || '')));
            return filtered.map(link => serializeLink(link, prefix));
        });
    }

    async create({ownerId, kind = 'book', targetId = '', title = '', ttlHours, maxDownloads = 0, prefix = ''}) {
        const normalizedKind = kind === 'shelf' ? 'shelf' : (kind === 'book' ? 'book' : '');
        if (!normalizedKind) throw new Error('Укажите тип ссылки: book или shelf');
        const cleanTarget = String(targetId || '').trim();
        if (!cleanTarget || cleanTarget.length > 512) throw new Error('Некорректный идентификатор объекта');
        const cleanOwner = String(ownerId || '').trim();
        if (!cleanOwner) throw new Error('Требуется авторизация профиля');

        return await this.withLock(async() => {
            const nowMs = Date.now();
            const {store} = await this.loadPruned(nowMs);
            const ownerCount = store.links.filter(link => link.ownerId === cleanOwner).length;
            if (ownerCount >= MAX_LINKS_PER_OWNER) {
                throw new Error(`Достигнут лимит активных общих ссылок (${MAX_LINKS_PER_OWNER})`);
            }
            const id = crypto.randomBytes(8).toString('hex');
            const token = crypto.randomBytes(32).toString('base64url');
            const createdAt = new Date(nowMs).toISOString();
            let expiresAt;
            if (ttlHours === 0) {
                expiresAt = undefined;
            } else {
                const rawHours = ttlHours === undefined || ttlHours === null ? 72 : Number(ttlHours);
                const bounded = Number.isFinite(rawHours) ? Math.min(Math.max(Math.floor(rawHours), 1), MAX_TTL_HOURS) : 72;
                expiresAt = new Date(nowMs + bounded * 3600 * 1000).toISOString();
            }
            const cleanTitle = String(title || '').trim().slice(0, 240) || 'Общая ссылка';
            const boundedDownloads = Number.isFinite(Number(maxDownloads))
                ? Math.min(Math.max(Math.floor(Number(maxDownloads)), 0), MAX_DOWNLOADS_LIMIT)
                : 0;
            const link = {
                id,
                token,
                kind: normalizedKind,
                targetId: cleanTarget,
                title: cleanTitle,
                ownerId: cleanOwner,
                createdAt,
                ...(expiresAt ? {expiresAt} : {}),
                maxDownloads: boundedDownloads,
                downloadCount: 0,
            };
            store.links.push(link);
            await this.saveLocked(store);
            return serializeLink(link, prefix);
        });
    }

    async revoke(ownerId, isAdmin = false, linkId = '') {
        const cleanId = String(linkId || '').trim();
        if (!cleanId) throw new Error('linkId is empty');
        return await this.withLock(async() => {
            const {store, pruned} = await this.loadPruned(Date.now());
            const before = store.links.length;
            store.links = store.links.filter(link => {
                if (link.id !== cleanId) return true;
                return !isAdmin && link.ownerId !== ownerId;
            });
            const removed = store.links.length !== before;
            if (removed || pruned) await this.saveLocked(store);
            return removed;
        });
    }

    async resolve(token = '') {
        if (!validToken(token)) return null;
        return await this.withLock(async() => {
            const {store} = await this.loadPruned(Date.now());
            return store.links.find(link => timingSafeEqualString(link.token, token)) || null;
        });
    }

    async consumeDownload(token = '') {
        if (!validToken(token)) return {status: 'missing'};
        return await this.withLock(async() => {
            const {store, pruned} = await this.loadPruned(Date.now());
            const link = store.links.find(item => timingSafeEqualString(item.token, token));
            if (!link) {
                if (pruned) await this.saveLocked(store);
                return {status: 'missing'};
            }
            if (link.maxDownloads > 0 && link.downloadCount >= link.maxDownloads) {
                return {status: 'limit_reached'};
            }
            link.downloadCount = (Number(link.downloadCount) || 0) + 1;
            await this.saveLocked(store);
            return {status: 'allowed', link: {...link}};
        });
    }
}

module.exports = ShareLinksStore;
