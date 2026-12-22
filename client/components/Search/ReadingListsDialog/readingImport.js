// Each preset is matched against the user's catalogue, never a remote service.
export const collections = [
    {name:'Школьное чтение', books:[
        ['Капитанская дочка','Пушкин'], ['Герой нашего времени','Лермонтов'],
        ['Мёртвые души','Гоголь'], ['Отцы и дети','Тургенев'], ['Обломов','Гончаров'],
        ['Преступление и наказание','Достоевский'], ['Война и мир','Толстой'],
        ['Вишнёвый сад','Чехов'], ['Гранатовый браслет','Куприн'], ['Собачье сердце','Булгаков'],
    ]},
    {name:'Романы — лауреаты «Хьюго»', books:[
        ['Дюна','Герберт'], ['Левая рука тьмы','Гуин'], ['Свидание с Рамой','Кларк'],
        ['Врата','Пол'], ['Гиперион','Симмонс'], ['Игра Эндера','Кард'],
        ['Нейромант','Гибсон'], ['Американские боги','Гейман'], ['Проблема трёх тел','Лю'],
    ]},
    {name:'Вокруг света с приключениями', books:[
        ['Остров сокровищ','Стивенсон'], ['Вокруг света за восемьдесят дней','Верн'],
        ['Белый Клык','Лондон'], ['Робинзон Крузо','Дефо'], ['Дети капитана Гранта','Верн'],
        ['Затерянный мир','Дойл'], ['Таинственный остров','Верн'], ['Копи царя Соломона','Хаггард'],
    ]},
];

const clean = value => String(value ?? '').trim();
const norm = value => clean(value).toLowerCase().replace(/ё/g, 'е').replace(/[^\p{L}\d]+/gu, ' ').trim();

function csv(text) {
    const header = text.split(/\r?\n/, 1)[0].replace(/"[^"]*"/g, '');
    const sep = [',',';','\t'].sort((a,b) => header.split(b).length - header.split(a).length)[0];
    const rows = [];
    let row = [], cell = '', quoted = false;
    for (let i = 0; i <= text.length; i++) {
        const c = text[i] ?? '\n';
        if (c === '"') {
            if (quoted && text[i + 1] === '"') { cell += '"'; i++; }
            else quoted = !quoted;
        } else if (!quoted && (c === sep || c === '\n' || c === '\r')) {
            row.push(cell.trim());
            if (row.length > 200) throw new Error('В таблице слишком много колонок');
            cell = '';
            if (c !== sep) {
                if (row.some(Boolean)) rows.push(row);
                row = [];
                if (rows.length > 5001) throw new Error('Импортируйте не более 5000 строк за раз');
            }
        } else cell += c;
    }
    if (quoted) throw new Error('Незакрытые кавычки в CSV');
    const names = (rows.shift() || []).map(norm);
    return rows.map(fields => Object.fromEntries(names.map((name,i) => [name,fields[i]])));
}

export function parseReadingList(text, json = false) {
    text = text.replace(/^\uFEFF/, '');
    const input = json ? JSON.parse(text) : csv(text);
    const list = Array.isArray(input) ? input : input.items || input.books;
    if (!Array.isArray(list) || list.length > 5000) throw new Error('Нужен список до 5000 книг');
    const rows = list.map(row => {
        const get = (...names) => clean(names.map(name => row[name]).find(Boolean));
        const title = get('title','название','название книги','книга','book','name').replace(/\s+\([^()]*#\d+[^()]*\)$/, '');
        const author = get('author','authors','автор','авторы','автор книги','author l f');
        const status = norm(get('exclusive shelf','status','статус','полка','статус чтения','категория','shelf','bookshelves'));
        const rating = Number(get('my rating','моя оценка','оценка','rating','rate').replace(',', '.'));
        const read = row.read === true || ['read','done','прочитал','прочитала','прочитано','прочитана','прочитанные','прочитанное'].includes(status)
            || (!status && !!get('date read','дата прочтения'));
        const want = ['to read','want','want to read','хочу','хочу прочитать','в планах','планирую','отложено'].includes(status);
        const reading = ['currently reading','reading','читаю'].includes(status);
        const isbn = get('isbn13','isbn','isbn 13','isbn 10').replace(/[^0-9X]/gi,'');
        return {title, author, isbn, read, want, reading, rating:rating > 0 && rating <= 10 ? Math.round(rating * 10) / 10 : 0};
    }).filter(row => row.title);
    if (!rows.length) throw new Error('Не найдена колонка Title или «Название» с названиями книг');
    if (rows.some(row => row.title.length > 512 || row.author.length > 512)) throw new Error('Слишком длинное название или имя автора');
    return rows;
}

export async function matchReadingRow(row, search, signal) {
    const options = {limit:60, del:0};
    if ([10,13].includes(row.isbn?.length)) {
        try {
            const result = await search({...options, isbn:row.isbn}, signal);
            if (result.found.length) return {choices:result.found, uid:result.totalFound === 1 ? result.found[0]._uid : ''};
        } catch (e) {
            if (!/isbn/i.test(e.message) || signal.aborted) throw e;
        }
    }
    const result = await search({...options, title:'=' + row.title}, signal);
    const words = norm(row.author).split(' ').filter(w => w.length >= 2 && w !== 'and');
    const choices = result.found.filter(book => norm(book.title) === norm(row.title));
    const exact = choices.filter(book => {
        const names = norm(book.author).split(' ');
        return words.length && words.every(word => names.includes(word));
    });
    return {choices, uid:exact.length === 1 && result.totalFound <= options.limit ? exact[0]._uid : ''};
}

export function readingShelves(rows, name, ratings) {
    const groups = new Map();
    for (const row of rows) {
        const book = row.choices.find(item => item._uid === row.uid);
        if (!book) continue;
        const names = [name];
        if (row.read) names.push(name + ' · Прочитано');
        if (row.want) names.push(name + ' · Хочу прочитать');
        if (row.reading) names.push(name + ' · Читаю');
        if (ratings && row.rating) names.push(name + ' · Оценка ' + row.rating);
        for (const shelf of names) {
            if (!groups.has(shelf)) groups.set(shelf, new Map());
            const entries = groups.get(shelf);
            entries.set(row.uid, {bookUid:row.uid, read:row.read || !!entries.get(row.uid)?.read,
                bookTitle:book.title, bookAuthor:book.author, bookSeries:book.series, bookExt:book.ext});
        }
    }
    return [...groups].map(([name, books]) => ({name, visibility:'private', books:[...books.values()]}));
}
