import assert from 'node:assert/strict';
import test from 'node:test';
import {gzipSync} from 'node:zlib';
import {earlierMentions,importStarDict,lookupWord} from '../client/components/Reader/selectionLookup.js';
import {matchReadingRow,parseReadingList,readingShelves} from '../client/components/Search/ReadingListsDialog/readingImport.js';

test('mentions end strictly before the selection, including the last snippet', () => {
    const text = 'Лев Левин Лев, лев. Лев спойлер';
    const hits = earlierMentions(text,'Лев',text.lastIndexOf('Лев'));
    assert.deepEqual(hits.map(h => h.offset),[15,10,0]);
    assert(!JSON.stringify(hits).includes('спойлер'));
    assert.throws(() => earlierMentions(text,'Лев',-1));
    assert.deepEqual(earlierMentions('А. А! А.', 'А.', 6).map(h => h.offset),[0]);
    assert.equal(earlierMentions('я '.repeat(60),'я',118).length,40);
});

test('local bilingual dictionary, raw and compressed, invalid indexes', async() => {
    const body = Buffer.from('привет');
    const entry = Buffer.alloc(8);
    entry.writeUInt32BE(body.length,4);
    const info = new File(['bookname=Test\nsametypesequence=m\nwordcount=1\n'],'test.ifo');
    const index = new File(['hello\0',entry],'test.idx');
    for (const data of [new File([body],'test.dict'),new File([gzipSync(body)],'test.dict.dz')]) {
        const dict = await importStarDict([info,index,data]);
        assert.equal(await lookupWord(dict,'Hello'), 'привет');
        assert.equal(await lookupWord(dict,'absent'), '');
    }
    await assert.rejects(importStarDict([info,index,new File([],'test.dict')]), /индекс/);
});

test('Goodreads, LiveLib and collection imports preserve statuses and quoted text', () => {
    const rows = parseReadingList('\uFEFFTitle,Author,Exclusive Shelf,My Rating,ISBN13\r\n"One, ""Two""",A,read,4,="9780306406157"\r\nNext,B,to-read,0,');
    assert.equal(rows[0].title,'One, "Two"');
    assert.equal(rows[0].isbn,'9780306406157');
    assert.equal(rows[0].read,true);
    assert.equal(rows[1].want,true);
    const ru = parseReadingList('Название;Автор;Статус;Моя оценка\n"Книга\n2";Иванов;Прочитано;9');
    assert.equal(ru[0].rating,9);
    assert.equal(ru[0].read,true);
    assert.equal(parseReadingList('{"items":[{"title":"Test"}]}',true)[0].title,'Test');
    assert.throws(() => parseReadingList('X;Y\n1;2'));
    const matched = rows.map((row,i) => ({...row,uid:String(i),choices:[{title:row.title,_uid:String(i)}]}));
    const lists = readingShelves([...matched,...matched], 'Мои',true);
    assert.equal(lists.length,4);
    assert.equal(lists[0].books.length,2);
    assert.equal(lists[0].books[0].read,true);
    assert.equal(lists[0].books[1].read,false);
});

test('do not auto-select ambiguous editions, incomplete matches or a namesake', async() => {
    const book = {author:'Иванов Иван',title:'Путь',_uid:'one'};
    const row = {author:'Иванов',title:'Путь'};
    const search = (...found) => async() => ({totalFound:found.length,found});
    const match = fn => matchReadingRow(row,fn,new AbortController().signal);
    assert.equal((await match(search(book))).uid,'one');
    assert.equal((await match(search(book,{...book,_uid:'two'}))).uid,'');
    assert.equal((await match(search({...book,author:'Петров'}))).uid,'');
    assert.equal((await match(async() => ({found:[book], totalFound:100}))).uid,'');
});
