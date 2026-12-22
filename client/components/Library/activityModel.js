const channels = {web:'Веб', opds:'OPDS', archive:'Архив', email:'Email', telegram:'Telegram'};

function splitValues(value, separator) {
    return (Array.isArray(value) ? value : String(value || '').split(separator)).map(s => s.trim()).filter(Boolean);
}
function yearReport(rows, year, genres = new Map()) {
    const months = Array(12).fill(0), authors = new Map(), categories = new Map();
    const count = (map, values) => {
        for (const key of new Set(values)) map.set(key, (map.get(key) || 0) + 1);
    };
    const top = map => [...map].sort((a,b) => b[1] - a[1] || a[0].localeCompare(b[0])).slice(0,5);
    const sorted = rows.filter(row => new Date(row.at * 1000).getFullYear() === year).sort((a,b) => a.at - b.at);
    for (const row of sorted) {
        months[new Date(row.at * 1000).getMonth()]++;
        count(authors, splitValues(row.author, /[:;]/));
        count(categories, splitValues(row.genre, /[:,;]/).map(code => genres.get(code) || code));
    }
    return {months, count:sorted.length, distinct:new Set(sorted.map(item => item.uid)).size,
        again:sorted.filter(item => item.again).length, first:sorted[0], last:sorted.at(-1),
        authors:top(authors), genres:top(categories)};
}

// Gaps are hints within the visible catalogue. Never allocate an array up to an untrusted volume number.
function volumes(rows) {
    const grouped = new Map(), numbers = new Set();
    for (const row of rows) {
        const n = Number(row.number);
        const numbered = Number.isFinite(n) && n > 0;
        if (numbered && Number.isSafeInteger(n)) numbers.add(n);
        const key = JSON.stringify([numbered ? n : null, row.author?.toLowerCase().trim(), row.title?.toLowerCase().trim()]);
        if (!grouped.has(key)) grouped.set(key, {key, number:numbered ? n : null, editions:[], channels:[], read:false});
        const group = grouped.get(key);
        group.editions.push(row);
        group.channels = [...new Set([...group.channels,...row.channels])];
        group.read ||= row.percent >= 0.999;
    }
    let previous = 0;
    const gaps = [];
    for (const n of [...numbers].sort((a,b) => a - b)) {
        if (n > previous + 1) gaps.push(n === previous + 2 ? String(n - 1) : (previous + 1) + '–' + (n - 1));
        previous = n;
    }
    return {groups:[...grouped.values()], gaps};
}
module.exports = {channels, volumes, yearReport};
