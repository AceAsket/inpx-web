// Use the reader's normalized offsets. Never build snippets from the unread suffix.
export function earlierMentions(text, query, offset) {
    const phrase = query.trim().replace(/\s+/gu, ' ');
    if (!phrase || !Number.isInteger(offset) || offset < 0 ||
        text.slice(offset, offset + phrase.length).toLowerCase() !== phrase.toLowerCase())
        throw new Error('Не удалось точно определить место. Выделите слово ещё раз.');
    const before = text.slice(0, offset);
    const pattern = new RegExp(phrase.replace(/[.*+?^\x24{}()|[\]\\]/g, '\\$&'), 'giu');
    const hits = [];
    for (const match of before.matchAll(pattern)) {
        const pos = match.index;
        const end = pos + match[0].length;
        if (/[\p{L}\d]/u.test(before[pos - 1] || '') || /[\p{L}\d]/u.test(before[end] || '')) continue;
        hits.push(pos);
        if (hits.length > 40) hits.shift();
    }
    return hits.reverse().map(pos => ({
        offset:pos,
        left:before.slice(Math.max(0, pos - 90), pos),
        match:before.slice(pos, pos + phrase.length),
        right:before.slice(pos + phrase.length, pos + phrase.length + 90),
    }));
}

const MiB = 1024 * 1024;
const invalid = 'Некорректный индекс StarDict';
async function unpack(file, limit) {
    if (file.size > limit) throw new Error('Словарь превышает допустимый размер');
    if (!/\.(dz|gz)$/i.test(file.name)) return file;
    if (typeof DecompressionStream === 'undefined') throw new Error('Распакуйте словарь перед импортом');
    const reader = file.stream().pipeThrough(new DecompressionStream('gzip')).getReader();
    const chunks = [];
    let total = 0;
    for (;;) {
        const {value, done} = await reader.read();
        if (done) return new Blob(chunks);
        total += value.length;
        if (total > limit) {
            await reader.cancel();
            throw new Error('Распакованный словарь превышает допустимый размер');
        }
        chunks.push(value);
    }
}

function scanIndex(bytes, wide, callback) {
    const data = new DataView(bytes.buffer, bytes.byteOffset, bytes.length);
    let start = 0;
    const decoder = new TextDecoder('utf-8', {fatal:true});
    while (start < bytes.length) {
        const end = bytes.indexOf(0, start);
        const next = end + (wide ? 13 : 9);
        if (end <= start || end - start > 1024 || next > bytes.length) throw new Error(invalid);
        const offset = wide ? Number(data.getBigUint64(end + 1)) : data.getUint32(end + 1);
        const size = data.getUint32(next - 4);
        const key = decoder.decode(bytes.subarray(start, end)).toLowerCase();
        if (callback(key, offset, size)) break;
        start = next;
    }
}

export async function importStarDict(files) {
    const info = files.find(f => /\.ifo$/i.test(f.name));
    const stem = info?.name.slice(0, -4);
    const index = files.find(f => f.name.replace(/\.idx(?:\.gz)?$/i, '') === stem && f.name !== stem);
    const body = files.find(f => f.name.replace(/\.dict(?:\.dz)?$/i, '') === stem && f.name !== stem);
    if (!info || !index || !body || info.size > 65536)
        throw new Error('Выберите вместе файлы .ifo, .idx и .dict или .dict.dz с общим именем');
    const meta = Object.fromEntries((await info.text()).split(/\r?\n/).map(line => line.split(/=(.*)/s)));
    const types = meta.sametypesequence || '';
    if (!/^[a-z]*$/.test(types)) throw new Error('Нужен текстовый или переводной словарь StarDict');
    const bytes = new Uint8Array(await (await unpack(index, 16 * MiB)).arrayBuffer());
    const dict = await unpack(body, 128 * MiB);
    const wide = meta.idxoffsetbits === '64';
    let count = 0;
    scanIndex(bytes, wide, (_, offset, size) => {
        if (offset + size > dict.size) throw new Error(invalid);
        count++;
    });
    if (!count || count !== Number(meta.wordcount)) throw new Error(invalid);
    return {name:meta.bookname || stem, count, bytes, wide, dict, types};
}

export async function lookupWord(dictionary, query) {
    const wanted = query.trim().toLowerCase();
    const entries = [];
    scanIndex(dictionary.bytes, dictionary.wide, (key, offset, size) => {
        if (wanted === key && size <= MiB) entries.push(dictionary.dict.slice(offset, offset + size));
        return entries.length >= 5;
    });
    const output = [];
    for (const entry of entries) {
        const text = await entry.text();
        for (const part of text.split('\0')) {
            if (!part) continue;
            const value = dictionary.types ? part : part.slice(1);
            const plain = value.replace(/<[^<>]{1,512}>/g, ' ').trim();
            if (plain) output.push(plain);
        }
    }
    return output.join('\n').slice(0, 32000);
}
