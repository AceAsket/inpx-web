const search = require('../../shared/CatalogSearch');
const model = require('../../shared/CatalogDiscovery');
const profileGenreFilter = require('../../shared/ProfileGenreFilter');
const DbSearcher = require('./DbSearcher');
const MAX_CHAR = String.fromCodePoint(0xFFFFF);
const KINDS = ['author', 'series', 'title'];
const Lookup = require('./CatalogLookupIndex');
const RustEntity = require('./RustCatalogueEntity');
const {visibleProgress, READ_PERCENT} = require('../../shared/ReadingProgress');
const compareEntityNames = new Intl.Collator('ru').compare;
const compareEntityUids = new Intl.Collator().compare;

function fraction(entry) {
    return Number(visibleProgress(entry)?.percent) || 0;
}

function volumeNumber(row, overrides) {
    if (!row) return 0;
    const override = overrides[row.uid.trim()];
    const value = Number(override && Object.hasOwn(override,'serno') ? override.serno : row.number);
    return Number.isFinite(value) && value > 0 ? value : 0;
}

function seriesKey(row, overrides) {
    const override = overrides[row.uid.trim()];
    const name = override && Object.hasOwn(override, 'series') ? override.series : row.series;
    const key = String(name || '').normalize('NFKC').replace(/\s+/g, ' ').trim().toLowerCase();
    return key === '?' ? '' : key;
}

function entityNextId(kind, members, overrides, progress, afterBookUid, firstUnread) {
    const following = (current, accept = () => true) => {
        let nextId = null, nearest = Infinity;
        if (current) for (const row of members) {
            const number = volumeNumber(row, overrides);
            if (number > current && number < nearest && accept(row)) {
                nearest = number;
                nextId = row.id;
            }
        }
        return nextId;
    };
    // A book card always navigates by number, independent of reading history.
    if (kind === 'series' && typeof afterBookUid === 'string')
        return following(volumeNumber(members.find(row => row.uid === afterBookUid), overrides));

    let last = null;
    for (const [index, row] of members.entries()) {
        const entry = progress[row.uid], percent = fraction(entry);
        if (percent <= 0) continue;
        const parsed = Date.parse(entry.updatedAt);
        const time = Number.isFinite(parsed) ? parsed : -Infinity;
        const partial = percent < READ_PERCENT, number = volumeNumber(row, overrides);
        // A bulk read mark shares one timestamp. Prefer an open book on a tie,
        // otherwise continue from the highest volume in the batch.
        if (!last || time > last.time || time === last.time && !last.partial && (partial || number >= last.number))
            last = {index, time, partial, number};
    }
    if (!last) return firstUnread;
    const active = members[last.index];
    const key = kind === 'author' ? seriesKey(active, overrides) : '';
    if (kind === 'author' && !key) return firstUnread;
    if (last.partial) return active.id;
    // On an author page keep the active cycle within the already filtered books.
    const unread = row => fraction(progress[row.uid]) < READ_PERCENT && (!key || seriesKey(row, overrides) === key);
    const next = last.number ? following(last.number, unread)
        : members.find((row, i) => i > last.index && unread(row))?.id;
    // Undated legacy progress cannot place an unnumbered introduction in the sequence.
    if (next == null && !Number.isFinite(last.time) && last.number) {
        const intro = members.find(unread);
        if (intro && !volumeNumber(intro, overrides)) return intro.id;
    }
    return next ?? null;
}

function encodeSelection(ids) {
    if (ids === null) return null;
    let largest = 0;
    for (const id of ids) if (id > largest) largest = id;
    const bitmapBytes = ids.length ? (largest >>> 3) + 1 : 0;
    if (bitmapBytes <= ids.length * 4) {
        const bytes = Buffer.alloc(bitmapBytes);
        for (const id of ids) bytes[id >>> 3] |= 1 << (id & 7);
        return {format:'bitmap',data:bytes.toString('base64')};
    }
    const bytes = Buffer.allocUnsafe(ids.length * 4);
    for (let index = 0; index < ids.length; index++) bytes.writeUInt32LE(ids[index], index * 4);
    return {format:'ids',data:bytes.toString('base64')};
}

function matchesScope(book, filters, restriction = null) {
    if (!book || book.del) return false;
    if (profileGenreFilter.isActive(restriction) && !profileGenreFilter.allowsBook(restriction, book)) return false;
    if (filters.sourceId && (book.sourceId || '') !== filters.sourceId.trim()) return false;
    for (const key of ['lang','ext']) {
        if (!filters[key]) continue;
        const values=filters[key].toLowerCase().split(key==='ext' ? /[,|]/ : ',').map(value=>value.trim());
        const actual=String(book[key] || '').toLowerCase();
        if (!values.includes(actual) && !(values.includes('?') && !actual)) return false;
    }
    if (filters.genre) {
        const genres=filters.genre.toLowerCase().split(',').map(value=>value.trim());
        if (!String(book.genre || '').toLowerCase().split(',').some(value=>genres.includes(value.trim()) || !value && genres.includes('?'))) return false;
    }
    return true;
}

class CatalogDiscovery {
    constructor(worker) {this.worker = worker; this.cache = new Map(); this.pending = new Map(); this.cacheBytes = 0;}

    close() {this.cache.clear(); this.pending.clear(); this.cacheBytes = 0;}

    async cached(key, work) {
        const {db, libraryAssetGeneration: generation} = this.worker;
        if (this.db !== db || this.generation !== generation) {
            this.db = db; this.generation = generation; this.cache.clear(); this.pending.clear(); this.cacheBytes = 0;
        }
        const saved = this.cache.get(key);
        if (saved && Date.now() - saved.at < 60000) {this.cache.delete(key); this.cache.set(key, saved); return saved.value;}
        if (this.pending.has(key)) return this.pending.get(key);
        const promise = (async() => {
            const value = await work(db);
            if (db !== this.worker.db || generation !== this.worker.libraryAssetGeneration)
                throw new Error('Библиотека обновилась. Повторите запрос');
            const bytes = Buffer.byteLength(JSON.stringify(value));
            if (bytes <= 1024 * 1024) {
                this.cacheBytes -= this.cache.get(key)?.bytes || 0;
                this.cache.set(key, {at: Date.now(), value, bytes}); this.cacheBytes += bytes;
                while (this.cache.size > 100 || this.cacheBytes > 8 * 1024 * 1024) {
                    const oldest = this.cache.keys().next().value;
                    this.cacheBytes -= this.cache.get(oldest).bytes; this.cache.delete(oldest);
                }
            }
            return value;
        })().finally(() => {if (this.pending.get(key) === promise) this.pending.delete(key);});
        this.pending.set(key, promise);
        return promise;
    }

    async suggest(options = {}, restriction = null) {
        const query = model.text(options.query || ''), filters = model.scope(options.filters);
        const kind = options.kind ?? '';
        if (kind !== '' && !KINDS.includes(kind)) throw new Error('Укажите title, author или series для подсказок');
        if (Array.from(query).length < model.MIN_SUGGEST_CHARS || !search.words(query).length || /^[=~*#?]/.test(query)) return {query, groups: [], corrections: []};
        return this.cached(JSON.stringify(['suggest', query, filters, kind, profileGenreFilter.cacheKey(restriction)]), db => {
            const lookup = this.worker.dbSearcher?.rustLookup;
            const suggest = native => this.suggestGroups(query, filters, kind, db, native, restriction);
            return lookup ? lookup.run(suggest, suggest) : suggest();
        });
    }

    async suggestGroups(query, filters, kind, db, native, restriction = null) {
        const groups = [];
        const scoped = Object.keys(filters).length > 1 || profileGenreFilter.isActive(restriction);
        let limited = false;
        for (const field of kind ? [kind] : KINDS) {
            const candidates = await Lookup.candidates(db, field, query, scoped, native);
            limited ||= candidates.limited;
            const rows = candidates.rows.filter(row => row.count > 0).sort((a, b) =>
                model.relevance(b.name, query) - model.relevance(a.name, query) || b.count - a.count || a.name.localeCompare(b.name));
            const byId = new Map((candidates.books || []).map(book => [book.id, book]));
            if (scoped || field === 'title') {
                const ids = [...new Set(rows.flatMap(row => row.bookIds))].filter(id => !byId.has(id));
                limited ||= ids.length > Lookup.fastLimits.books;
                for (const book of await Lookup.books(db, ids)) byId.set(book.id, book);
            }
            const items = [];
            for (const row of rows) {
                const matching = row.bookIds.map(id => byId.get(id)).filter(book => matchesScope(book, filters, restriction));
                if ((scoped || field === 'title') && !matching.length) {
                    limited ||= !row.complete;
                    continue;
                }
                const complete = row.complete && row.bookIds.every(id => byId.has(id));
                const count = scoped ? (complete ? matching.length : null) : row.count;
                const item = {name:row.name, count};
                if (scoped && !complete) {
                    item.limited = true;
                    limited = true;
                }
                if (field === 'title') item.book = matching[0];
                items.push(item);
                if (items.length === 6) break;
            }
            groups.push({kind:field, items});
        }
        const corrections = groups.some(group => group.items.length) ? []
            : await this.correct(query, kind ? [kind] : KINDS, filters, db, native, restriction);
        return {query, groups, corrections, ...(limited ? {limited:true} : {})};
    }

    async correct(query, fields, filters, db, native, restriction = null) {
        const tokens = search.words(query), result = [], deadline = Date.now() + 240;
        if (tokens.length > 6 || !await db.tableExists({table: 'word'})) return result;
        for (const field of fields) for (let position = 0; position < tokens.length; position++) {
            if (result.length >= 3 || Date.now() >= deadline) return result;
            if (tokens[position].length < 4 || tokens[position].length > 40) continue;
            const token = search.root(tokens[position]);
            const words=await Lookup.wordCandidates(db,field,token,{typo:true,native});
            const candidates=words.rows.filter(row=>model.distance(row.word,token,1)===1);
            if (!candidates.length) continue;
            const books=await Lookup.books(db,[...new Set(candidates.flatMap(row=>row.bookIds))]);
            for (const candidate of candidates) {
                const book=books.find(book=>candidate.bookIds.includes(book.id) && matchesScope(book,filters,restriction));
                const word = search.words(book?.[field]).find(word => search.root(word) === candidate.word);
                if (!word) continue;
                const corrected = tokens.map((value, index) => index === position ? word : value).join(' ');
                if (result.some(item => item.kind === field && item.query === corrected)) continue;
                if (search.match(book[field],corrected))
                    result.push({kind: field, query: corrected});
                if (result.length >= 3) return result;
            }
        }
        return result;
    }

    async browse(options = {}, restriction = null) {
        const kind = options.kind;
        if (!['author', 'series'].includes(kind)) throw new Error('Укажите авторов или серии');
        const prefix = model.prefix(options.prefix || ''), filters = model.scope(options.filters);
        const restricted = profileGenreFilter.isActive(restriction);
        const scopedFilters = restricted ? {...filters, [DbSearcher.profileGenreFilterKey]: restriction} : filters;
        return this.cached(JSON.stringify(['browse', kind, prefix, filters, profileGenreFilter.cacheKey(restriction)]), async db => {
            const scoped = Object.keys(filters).length > 1 || restricted;
            const searcher = this.worker.dbSearcher;
            let selected = null;
            const selectBooks = async() => {
                if (scoped && selected === null) selected = (await searcher.selectBookIds(scopedFilters)) || [];
                return selected;
            };
            if (db.nativeCatalogue) {
                const native = await searcher.rustLookup?.run(async process => {
                    let selection = {kind:'all'};
                    if (prefix) {
                        const ranges = await process.nameWindows(kind, [[prefix,prefix+MAX_CHAR]], 'nameBrowse');
                        if (!ranges) return null;
                        selection = {kind:'windows',ranges};
                    }
                    const packed = scoped
                        ? (!restricted && await searcher.discoverySelection?.(filters)) || encodeSelection(await selectBooks())
                        : null;
                    return process.nameQuery('browseNames',kind,{prefix,selection,selected:packed});
                }, () => null);
                if (native) return {kind,prefix,total:native.total,
                    groups:native.groups.sort((a,b)=>a.prefix.localeCompare(b.prefix)),
                    items:native.items.sort((a,b)=>a.name.localeCompare(b.name))};
                const allowedIds = await selectBooks();
                const {order,ids} = await searcher.nameKeys(kind,prefix || undefined,prefix ? prefix+MAX_CHAR : undefined);
                const labels = order.labelById ||= new Map(order.labels);
                const groups = new Map(), items = [];
                const allowed = allowedIds ? new Set(allowedIds) : null;
                const matching = ids.filter(id=>labels.get(id)!=='?' && labels.get(id).startsWith(prefix));
                let total = 0;
                for (let offset=0;offset<matching.length;offset+=1024) {
                    const keys = matching.slice(offset,offset+1024);
                    for (const row of await searcher.readNameRows(kind,keys,allowed ? 'postings' : 'nameRows')) {
                        const count = allowed ? row.bookIds.reduce((sum,id)=>sum+Number(allowed.has(id)),0) : row.bookCount;
                        if (!count) continue;
                        total++;
                        if (items.length<201) items.push({name:row.name,count});
                        const remaining = labels.get(row.id).slice(prefix.length);
                        let next = '';
                        for (const char of remaining) {next+=char;if (char.trim()) break;}
                        const value = prefix+next;
                        const group = groups.get(value) || {prefix:value,count:0,books:0};
                        if (!remaining) group.name = row.name;
                        group.count++;
                        group.books+=count;
                        groups.set(value,group);
                    }
                }
                return {kind,prefix,total,
                    groups:total>200 ? [...groups.values()].sort((a,b)=>a.prefix.localeCompare(b.prefix)) : [],
                    items:total<=200 ? items.sort((a,b)=>a.name.localeCompare(b.name)) : []};
            }
            const allowedIds = await selectBooks();
            const result = await db.select({table: kind, rawResult: true, where: `
                const selected = ${allowedIds ? `new Set(${db.esc(Array.from(allowedIds))})` : 'null'};
                const prefix = ${db.esc(prefix)}, groups = new Map(), items = [];
                let total = 0;
                for (const id of ${prefix ? `@dirtyIndexLR('value', ${db.esc(prefix)}, ${db.esc(prefix + MAX_CHAR)})` : '@all()'}) {
                    const row = @unsafeRow(id);
                    if (!row || row.value === '?' || !row.value.startsWith(prefix)) continue;
                    const count = selected ? row.bookIds.reduce((n, id) => n + Number(selected.has(id)), 0) : row.bookCount;
                    if (!count) continue;
                    total++;
                    if (items.length < 201) items.push({name: row.name, count});
                    const remaining = row.value.slice(prefix.length);
                    let next = '';
                    for (const char of Array.from(remaining)) {next += char; if (char.trim()) break;}
                    const value = prefix + next;
                    const group = groups.get(value) || {prefix: value, count: 0, books: 0};
                    if (!remaining) group.name = row.name;
                    group.count++; group.books += count; groups.set(value, group);
                }
                return {prefix, total, groups: total > 200 ? Array.from(groups.values()).sort((a, b) => a.prefix.localeCompare(b.prefix)) : [],
                    items: total <= 200 ? items.sort((a, b) => a.name.localeCompare(b.name)) : []};
            `});
            return {...result[0].rawResult, kind};
        });
    }

    async entity(options = {}, user = null, restriction = null) {
        const kind = options.kind, name = model.text(options.name || '', 500);
        if (!['author', 'series'].includes(kind) || !name) throw new Error('Укажите автора или серию');
        const filters = model.scope(options.filters), page = Math.max(1, Math.floor(Number(options.page) || 1));
        const limit = Math.max(1, Math.min(100, Math.floor(Number(options.limit) || 40)));
        const db = this.worker.db, generation = this.worker.libraryAssetGeneration;
        const restricted = profileGenreFilter.isActive(restriction);
        // Only public order/metadata is cached. Progress is evaluated against the current profile on every request.
        const orderFor = filters => this.cached(JSON.stringify(['entity', kind, name, filters, profileGenreFilter.cacheKey(restriction)]), async activeDb => {
            if (activeDb !== db) throw new Error('Библиотека обновилась. Повторите запрос');
            let rows = restricted ? null : await RustEntity.rows(this.worker.dbSearcher,kind,name,filters);
            if (rows === null) {
                const query = {...filters, [kind]: '=' + name};
                if (restricted) query[DbSearcher.profileGenreFilterKey] = restriction;
                const ids = await this.worker.dbSearcher.selectBookIds(query);
                if (db !== this.worker.db || generation !== this.worker.libraryAssetGeneration)
                    throw new Error('Библиотека обновилась. Повторите запрос');
                if (db.nativeCatalogue) {
                    rows = (await db.booksByIds(ids || [],['id','_uid','title','series','serno'])).map(row=>({
                        id:row.id,uid:row._uid,title:row.title,series:row.series,number:row.serno,
                    }));
                } else {
                    const [result] = await db.select({table: 'book', rawResult: true, where: `
                        const rows = [];
                        for (const id of ${db.esc(Array.from(ids || []))}) {
                            const row = @unsafeRow(id);
                            rows.push({id: row.id, uid: row._uid, title: row.title, series: row.series || '', number: Number(row.serno) || 0});
                        }
                        rows.sort((a, b) => ${kind === 'author' ? "a.series.localeCompare(b.series, 'ru') ||" : ''}
                            a.number - b.number || a.title.localeCompare(b.title, 'ru') || a.uid.localeCompare(b.uid));
                        return rows;
                    `});
                    rows = result.rawResult;
                }
            }
            if (db.nativeCatalogue) {
                for (const row of rows) {
                    row.series ||= '';
                    row.number = Number(row.number) || 0;
                }
                rows.sort((a,b)=>(kind==='author' ? compareEntityNames(a.series,b.series) : 0)
                    || a.number-b.number || compareEntityNames(a.title,b.title) || compareEntityUids(a.uid,b.uid));
            }
            const members = rows.map(({id,uid,number,series})=>kind === 'series' ? {id,uid,number} : {id,uid,number,series});
            const series = kind === 'author' ? [...new Set(rows.map(row => row.series).filter(Boolean))].slice(0,200) : [];
            return {members,series,packed:db.bookStoreCatalogueEntities ? RustEntity.packOrder(members) : null};
        });
        const ordered = await orderFor(filters);
        const progress = user?.readerProgress || {};
        const result = await RustEntity.page(db,ordered,progress,page,limit,Boolean(user))
            || await this.readEntityPage(db,ordered.members,progress,page,limit);
        const after = kind === 'series' && typeof options.afterBookUid === 'string';
        const includeUnread = user && kind === 'series' && options.includeFirstUnreadVolume === true;
        const personal = {};
        if (user) personal.started = ordered.members.some(row => fraction(progress[row.uid]) > 0);
        const selectNext = after || personal.started;
        const overrides = selectNext || includeUnread ? await this.worker.readingListStore.getMetadataOverrides() : undefined;
        if (includeUnread) {
            // The action covers all permitted volumes, even outside the current filter and page.
            const all = Object.keys(filters).some(key => key !== 'del') ? await orderFor(model.scope()) : ordered;
            personal.firstUnreadVolume = null;
            personal.hasUnreadBooks = false;
            for (const row of all.members) {
                if (fraction(progress[row.uid]) >= READ_PERCENT) continue;
                personal.hasUnreadBooks = true;
                const volume = volumeNumber(row, overrides);
                if (volume && (personal.firstUnreadVolume === null || volume < personal.firstUnreadVolume))
                    personal.firstUnreadVolume = volume;
            }
        }
        if (selectNext) {
            result.nextId = entityNextId(kind, ordered.members, overrides, progress, options.afterBookUid, result.nextId);
            if (result.nextId !== null && !result.books.some(book => book.id === result.nextId)) {
                const ids = [result.nextId];
                result.books.push(...(db.booksByIds ? await db.booksByIds(ids)
                    : await db.select({table:'book',where:`@@id(${db.esc(ids)})`})));
            }
        }
        await this.worker.applyMetadataOverridesToSearchResult({found: result.books}, overrides);
        const byId = new Map(result.books.map(book => [book.id, {...book, _readerProgress: progress[book._uid]}]));
        if (db !== this.worker.db || generation !== this.worker.libraryAssetGeneration) throw new Error('Библиотека обновилась. Повторите запрос');
        return {kind, name, total: ordered.members.length, page: result.page, pageCount: result.pageCount, limit,
            read: user ? result.read : null, next: result.nextId === null ? null : byId.get(result.nextId),
            books: result.ids.map(id => byId.get(id)), series: ordered.series, ...personal,
        };
    }

    async readEntityPage(db,ordered,progress,page,limit) {
        const completed = row => fraction(progress[row.uid]) >= READ_PERCENT;
        const read = ordered.filter(completed).length, nextId = ordered.find(row => !completed(row))?.id ?? null;
        const pageCount = Math.max(1, Math.ceil(ordered.length / limit)), currentPage = Math.min(page, pageCount);
        const ids = ordered.slice((currentPage - 1) * limit, currentPage * limit).map(row=>row.id);
        const wanted = [...new Set([...ids, ...(nextId === null ? [] : [nextId])])];
        const books = db.booksByIds ? await db.booksByIds(wanted)
            : wanted.length ? await db.select({table:'book',where:`@@id(${db.esc(wanted)})`}) : [];
        return {page:currentPage,pageCount,read,nextId,ids,books};
    }

    async markSeriesUntil(userId, options, restriction = null) {
        const name = model.text(options.name || '', 500), uid = model.text(options.bookUid || '', 512);
        if (!name || !uid) throw new Error('Выберите том серии');
        const native = profileGenreFilter.isActive(restriction) ? null : await RustEntity.seriesVolumes(this.worker,name,uid);
        if (native) {
            if (native.status === 'invalidVolume') throw new Error('Для этого тома не указан номер в серии');
            if (native.status === 'tooMany') throw new Error('В серии больше 5000 книг. Выберите меньший диапазон');
            return this.worker.readingListStore.setBooksRead(userId,native.uids,true);
        }
        const result = await this.worker.getSeriesBookList(name, {del: '0'}, restriction);
        const target = result.books.find(book => book._uid === uid);
        if (!target || !Number.isFinite(Number(target.serno)) || Number(target.serno) <= 0)
            throw new Error('Для этого тома не указан номер в серии');
        const uids = result.books.filter(book => Number(book.serno) > 0 && Number(book.serno) <= Number(target.serno)).map(book => book._uid);
        if (uids.length > 5000) throw new Error('В серии больше 5000 книг. Выберите меньший диапазон');
        return this.worker.readingListStore.setBooksRead(userId, uids, true);
    }

    async randomBook(options = {}, user = null, restriction = null) {
        const filters = model.scope(options.filters);
        // The random picker accepts a minimum rating and comma-separated formats.
        // DbSearcher expects individual scores and pipe-separated formats.
        const minLibrate = Number(options.filters?.librate) || 0;
        if (minLibrate >= 1) {
            filters.librate = [1, 2, 3, 4, 5].filter(score => score >= minLibrate).join(',');
            if (!filters.librate) return {book: null, totalCandidates: 0};
        }
        if (filters.ext) filters.ext = filters.ext.replaceAll(',', '|');
        const date = options.filters?.date;
        if (typeof date === 'string' && date) {
            if (date.length > 21 || !/^[\d-]*(?:,[\d-]*)?$/.test(date))
                throw new Error('Некорректный период поступления');
            filters.date = date;
        }
        const restricted = profileGenreFilter.isActive(restriction);
        const scopedFilters = restricted ? {...filters, [DbSearcher.profileGenreFilterKey]: restriction} : filters;
        const db = this.worker.db;
        const searcher = this.worker.dbSearcher;
        const hasFilters = Object.keys(filters).length > 1 || restricted;
        let ids = hasFilters
            ? ((await searcher.selectBookIds(scopedFilters)) || [])
            : (await db.catalogueBookIds());
        ids = Array.isArray(ids) ? ids.slice() : Array.from(ids || []);
        const totalCandidates = ids.length;
        if (!totalCandidates)
            return {book: null, totalCandidates: 0};

        const unreadOnly = options.unreadOnly === true;
        const excluded = new Set(
            (Array.isArray(options.excludeUids) ? options.excludeUids : [])
                .map((uid) => String(uid || '').trim())
                .filter(Boolean)
                .slice(0, 100)
        );
        const progressMap = (user && user.readerProgress && typeof user.readerProgress === 'object')
            ? user.readerProgress
            : null;
        const crypto = require('node:crypto');
        let remaining = ids.length;
        let sampled = 0;

        while (remaining > 0) {
            const batchLimit = sampled < 96 ? 16 : (sampled < 1024 ? 128 : 512);
            const batchSize = Math.min(batchLimit, remaining);
            const batch = [];
            for (let i = 0; i < batchSize; i += 1) {
                const pick = crypto.randomInt(remaining);
                remaining -= 1;
                const chosen = ids[pick];
                ids[pick] = ids[remaining];
                ids[remaining] = chosen;
                batch.push(chosen);
            }
            sampled += batchSize;
            const rows = db.booksByIds
                ? await db.booksByIds(batch)
                : (batch.length ? await db.select({table: 'book', where: `@@id(${db.esc(batch)})`}) : []);
            for (const row of (rows || [])) {
                if (!row || row.del || !matchesScope(row, filters, restriction))
                    continue;
                if (minLibrate >= 1 && (Number(row.librate) || 0) < minLibrate)
                    continue;
                const uid = String(row._uid || '').trim();
                if (!uid || excluded.has(uid))
                    continue;
                const entry = progressMap ? progressMap[uid] : null;
                if (unreadOnly && entry && (entry.hidden === true || (Number(entry.percent) || 0) >= 0.999))
                    continue;
                const {found} = await this.worker.applyMetadataOverridesToSearchResult({found: [row]});
                const book = found[0] ? {...found[0]} : {...row};
                if (entry)
                    book._readerProgress = entry;
                return {book, totalCandidates};
            }
        }
        return {book: null, totalCandidates};
    }
}

module.exports = CatalogDiscovery;
