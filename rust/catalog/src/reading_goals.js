(function readingGoals(input) {
    'use strict';
    const {now, op, request = {}} = input;
    const DAY = 86400;
    const kinds = ['annual','weekly','series','later','bingo','tasting','slow','weekday','author',
        'decades','quotes','buddy','random','genre','reread'];
    const badgeIds = ['first','lamp','volumes','return','margins','year','wait','dice','ink','compass',
        'time','ears','snail','letter','encore'];
    const state = input.state || {};
    for (const key of ['goals','history','activity','waiting','earned']) state[key] ||= {};
    function assert(condition, message) { if (!condition) throw new Error(message); }
    function key(value, max = 512) {
        assert(typeof value === 'string' && value.trim() && value.length <= max &&
            !Object.hasOwn(Object.prototype,value) && value !== 'prototype','Некорректный идентификатор');
        return value;
    }
    function integer(value, min, max) {
        assert(Number.isSafeInteger(value) && value >= min && value <= max, 'Число вне допустимого диапазона');
        return value;
    }
    function timestamp(value) {return integer(value,1,now + 300);}
    function record(map, id) {return map[key(id)] ||= {};}
    function stamp(value) {return Math.floor(Date.parse(value) / 1000) || 0;}
    function utcDay(t, offset) {return Math.floor((t + offset * 60) / DAY);}
    function datesec(day) {return new Date(day * DAY * 1000);}
    function weekday(day) {return (datesec(day).getUTCDay()+6)%7;}
    function words(value) {return String(value || '').trim().toLowerCase();}
    function list(value) {return Array.isArray(value) ? value : [];}
    function arrayOfKeys(value, limit) {
        assert(Array.isArray(value) && value.length <= limit,'Слишком много книг');
        return [...new Set(value.map(v=>key(v)))];
    }
    function ranges(original, added) {
        const sorted = original.concat(added).sort((a,b)=>a[0]-b[0]);
        const result=[];
        for (const pair of sorted) {
            const last=result[result.length-1];
            if (last && pair[0] <= last[1]) last[1]=Math.max(last[1],pair[1]);
            else result.push([pair[0],pair[1]]);
        }
        return result;
    }
    function interval(uid, mode, start, end) {
        assert(mode==='text' || mode==='audio','Неизвестный режим чтения');
        timestamp(start); timestamp(end);
        assert(end>start,'Пустой сеанс');
        const book=record(state.activity,uid);
        book[mode]=ranges(book[mode] || [],[[start,end]]);
    }
    function plan(raw, created, timezone) {
        const kind=raw.kind;
        assert(kinds.includes(kind),'Неизвестная цель');
        const target=integer(raw.target ?? 1,1,kind==='weekly'?7:9999);
        const minutes=integer(raw.minutes ?? 15,1,1440);
        const zone=integer(timezone,-840,840);
        const books=arrayOfKeys(raw.books || [],2000);
        const value=String(raw.value || '').trim();
        assert(value.length<=256,'Слишком длинное название');
        if (['series','author','genre'].includes(kind)) assert(value,'Выберите автора, серию или жанр');
        if (['slow','buddy','reread','random'].includes(kind)) assert(books.length===1,'Выберите одну книгу');
        if (kind==='tasting') assert(books.length===3,'Выберите три разные книги');
        if (['series','later'].includes(kind)) assert(books.length,'Выберите книги');
        const decades=Array.from(new Set(list(raw.decades).map(v=>integer(v,1000,2990))));
        if (kind==='decades') assert(decades.length===3 && decades.every(v=>v%10===0),'Выберите три разных десятилетия');
        const deadline=raw.deadline || '';
        if (deadline || ['later','buddy','bingo'].includes(kind)) {
            assert(/^\d{4}-\d{2}-\d{2}$/.test(deadline) && Number.isFinite(Date.parse(deadline)) &&
                new Date(Date.parse(deadline)).toISOString().slice(0,10)===deadline,'Укажите дату');
        }
        return {kind,books,target,minutes,value,decades,deadline,zone,created:timestamp(created),
            weekday:integer(raw.weekday ?? 6,0,6),birthYear:integer(raw.birthYear ?? 1990,1000,2999)};
    }
    if (op==='import') {
        const data=input.incoming;
        assert(data && typeof data==='object' && !Array.isArray(data),'Некорректная история целей');
        for (const [id,g] of Object.entries(data.goals || {})) {
            const checked=plan(g,g.created,g.zone);
            if (g.choice && checked.books.includes(g.choice)) checked.choice=g.choice;
            if (checked.kind==='bingo') checked.known=arrayOfKeys(g.known || [],20000);
            if (g.done) checked.done=timestamp(g.done);
            if (checked.kind==='bingo') checked.before=arrayOfKeys(g.before || [],20000);
            key(id,100);
            const existing=state.goals[id];
            if(!existing) state.goals[id]=checked;
            else if(checked.done && existing.kind===checked.kind) existing.done=Math.min(existing.done || Infinity,checked.done);
        }
        for (const [uid,h] of Object.entries(data.history || {})) {
            const row=record(state.history,uid);
            if(!row.publicationYear && /^\d{4}$/.test(String(h.publicationYear || ''))) row.publicationYear=String(h.publicationYear);
            for (const field of ['first','reread','reopened','again','chapter']) {
                if (h[field]) row[field]=Math.min(timestamp(h[field]),row[field] || Infinity);
            }
        }
        assert(Object.keys(state.history).length<=50000,'Слишком большая история книг');
        for (const [uid,a] of Object.entries(data.activity || {})) {
            const book=record(state.activity,uid);
            for (const mode of ['text','audio']) {
                const extra=list(a[mode]);
                if (!extra.length) continue;
                for (const [start,end] of extra) {
                    timestamp(start);timestamp(end);
                    assert(end>start,'Пустой сеанс');
                }
                book[mode]=ranges(book[mode] || [],extra);
            }
        }
        assert(JSON.stringify(state.activity).length<=12*1024*1024,'Слишком большая история чтения');
        for (const [uid,v] of Object.entries(data.waiting || {})) {
            key(uid);
            assert(typeof v==='string' && v.length<=64,'Некорректная дата ожидания');
            if (stamp(v)>0 && (!state.waiting[uid] || stamp(v)<stamp(state.waiting[uid]))) state.waiting[uid]=v;
        }
        assert(Object.keys(state.waiting).length<=50000,'Слишком большой список ожидания');
        for (const [id,v] of Object.entries(data.earned || {})) {
            if (!badgeIds.includes(id) || state.earned[id]) continue;
            state.earned[id]={at:timestamp(v.at),books:arrayOfKeys(v.books || [],2000),detail:String(v.detail || '').slice(0,1024)};
        }
        assert(Object.keys(state.goals).length<=100,'Слишком много целей');
        return JSON.stringify(state);
    }
    function award(id,books=[],detail='',at=now) {
        if (!state.earned[id]) state.earned[id]={at,books,detail};
    }
    if (op==='activity') {
        const events=request.events;
        assert(Array.isArray(events) && events.length<=128,'Слишком много событий');
        for (const e of events) {
            assert(e.end-e.start<=6*3600,'Слишком длинный сеанс');
            interval(e.uid,e.mode,e.start,e.end);
            if (e.chapter && e.mode==='text') {const h=record(state.history,e.uid);h.chapter=Math.max(h.chapter || 0,e.end);}
        }
        return JSON.stringify({state,view:{accepted:true}});
    }
    if (op==='visit') {
        const uid=key(request.bookUid);
        const note=list(input.marks?.[uid]).find(m=>m.id===request.markId && m.note);
        if(note && stamp(note.createdAt)>0 && now-stamp(note.createdAt)>=30*DAY) award('letter',[uid],String(note.excerpt || note.note).slice(0,1024));
        return JSON.stringify({state,view:{accepted:true}});
    }
    const meta=new Map(list(input.meta).map(b=>[b.uid,b]));
    const marks=input.marks || {};
    const progress=input.progress || {};
    const aliases=new Set(Object.keys(progress).filter(uid=>progress[uid]?.relinkedTo));
    for (const [uid,row] of Object.entries(progress)) {
        if (row.percent>=0.999 && !row.hidden && !aliases.has(uid) && stamp(row.updatedAt)>0)
            record(state.history,uid).first ||= stamp(row.updatedAt);
    }
    const finished=Object.entries(state.history).filter(([u,h])=>h.first && !aliases.has(u))
        .sort(([,a],[,b])=>a.first-b.first);
    const hasFinished=u=>!!state.history[u]?.first && !aliases.has(u);
    function authors(u) {return String(meta.get(u)?.author || '').split(/[:;]/).map(words).filter(Boolean);}
    function genres(u) {return String(meta.get(u)?.genre || '').split(/[:,;]/).map(words).filter(Boolean);}
    function year(u) {return Number(String(meta.get(u)?.year || '').match(/^\d{4}/)?.[0]) || 0;}
    const shelves=list(input.shelves);
    if (op==='save') {
        const id=key(request.id,100),raw={...input.goal};
        if (state.goals[id] && !request.replace) return JSON.stringify({state,view:{saved:true}});
        if (raw.kind==='random' || raw.kind==='later') {
            const shelf=shelves.find(s=>s.id===raw.shelf);
            assert(shelf,'Выберите свою полку');
            const available=shelf.books.filter(u=>!hasFinished(u));
            if(raw.kind==='random') {
                assert(available.length,'На этой полке нет непрочитанных книг');
                raw.books=[available[Math.floor(Math.random()*available.length)]];
            } else assert(list(raw.books).every(u=>available.includes(u)),'Выберите непрочитанные книги с полки');
        }
        const g=plan(raw,state.goals[id]?.created || now,request.zone || 0);
        if (g.deadline) assert(stamp(g.deadline)+DAY-g.zone*60>now,'Дата уже прошла');
        if (g.kind==='reread') {
            assert(hasFinished(g.books[0]),'Книгу сначала нужно дочитать');
            const history=state.history[g.books[0]]; history.reread ||= now;
        }
        if(g.kind==='genre') assert(!finished.some(([u])=>genres(u).includes(words(g.value))),'Этот жанр уже прочитан');
        if(g.kind==='bingo') {
            g.known=[...new Set(finished.flatMap(([u])=>authors(u)))];
            g.before=[...new Set(finished.flatMap(([u])=>genres(u)))];
        }
        assert(state.goals[id] || Object.keys(state.goals).length<100,'Достигнут лимит целей');
        state.goals[id]=g;
    } else if (op==='remove') delete state.goals[key(request.id,100)];
    else if (op==='taste') {
        const g=state.goals[key(request.id,100)],uid=key(request.bookUid);
        assert(g?.kind==='tasting' && g.books.includes(uid),'Книги нет в дегустации');
        record(state.history,uid).chapter=now;
    } else if (op==='pick') {
        const g=state.goals[key(request.id,100)];
        assert(g?.kind==='tasting' && g.books.includes(request.bookUid) &&
            g.books.every(u=>state.history[u]?.chapter>=g.created),'Сначала прочитайте три первые главы');
        g.choice=request.bookUid;
    }
    const notes=[];
    for(const [uid,bookMarks] of Object.entries(marks)) {
        if(aliases.has(uid))continue;
        const fragments=new Set();
        for(const m of list(bookMarks)) if(m.note && m.excerpt) {
            fragments.add([m.sectionId,m.percent,m.excerpt].join('|'));
            notes.push({uid,id:m.id,excerpt:m.excerpt,note:m.note,at:stamp(m.createdAt)});
        }
        if(fragments.size>=3) award('margins',[uid]);
    }
    function daily(spans,zone,from=0,to=Infinity) {
        const days=new Map();
        for(const [s,e] of spans) {
            let i=Math.max(s,from),end=Math.min(e,to);
            while(i<end) {
                const d=utcDay(i,zone),cut=Math.min(end,(d+1)*DAY-zone*60);
                days.set(d,(days.get(d)||0)+cut-i);i=cut;
            }
        }
        return days;
    }
    const textSpans=ranges([],Object.values(state.activity).flatMap(a=>a.text || []));
    const zone=integer(request.zone || 0,-840,840);
    const byAuthor=new Map(),byDecade=new Map();
    for(const [uid,h] of finished) {
        award('first',[uid],'',h.first);
        for(const a of authors(uid)) {const books=byAuthor.get(a)||new Set();books.add(uid);byAuthor.set(a,books);
            if(books.size===3) award('ink',[...books],meta.get(uid)?.author);}
        if(year(uid)) byDecade.set(Math.floor(year(uid)/10),uid);
        if(byDecade.size===3) award('time',[...byDecade.values()]);
        const spans=state.activity[uid]?.text || [];
        const until=spans.filter(([s])=>s<=h.first);
        if(until.some(([s],i)=>i && s-until[i-1][1]>=30*DAY)) award('return',[uid]);
        if(daily(until,zone,0,h.first+1).size>=10) award('snail',[uid]);
        const wait=stamp(state.waiting[uid]);
        if(wait && until[0]?.[0]-wait>=90*DAY) award('wait',[uid]);
        if(h.again) award('encore',[uid],'',h.again);
    }
    for(const [uid,a] of Object.entries(state.activity)) {
        const total=spans=>(spans || []).reduce((sum,[s,e])=>sum+e-s,0);
        if(total(a.text)>=900 && total(a.audio)>=900) award('ears',[uid]);
    }
    const goals=[];
    for(const [id,g] of Object.entries(state.goals)) {
        let target=g.target,count=0,detail='',books=g.books,quotes=[];
        const day=utcDay(now,g.zone), beginning=datesec(utcDay(g.created,g.zone));
        let from=g.created, to=g.deadline ? stamp(g.deadline)+DAY-g.zone*60 : Infinity;
        if(g.kind==='annual') {
            const y=beginning.getUTCFullYear();
            from=Date.UTC(y,0,1)/1000-g.zone*60;to=Date.UTC(y+1,0,1)/1000-g.zone*60;
        } else if(g.kind==='author') {
            to=Date.UTC(beginning.getUTCFullYear(),beginning.getUTCMonth()+1,1)/1000-g.zone*60;
        }
        const recent=finished.filter(([,h])=>h.first>=from && h.first<to).map(([u])=>u);
        switch(g.kind) {
            case 'annual': count=recent.length;books=recent;break;
            case 'weekly': case 'weekday': {
                const days=daily(textSpans,g.zone,from,to);
                const weeks=new Map();
                for(const [d,seconds] of days) if(seconds>=g.minutes*60) {
                    const wk=d-weekday(d);weeks.set(wk,(weeks.get(wk)||0)+1);
                    if(weekday(d)===g.weekday) count++;
                }
                if(g.kind==='weekly') {
                    for(const [week,n] of weeks) if(n>=target) award('lamp',[],datesec(week).toISOString().slice(0,10));
                    count=weeks.get(day-weekday(day)) || 0;
                }
                break;
            }
            case 'series': target=books.length;count=books.filter(hasFinished).length;break;
            case 'later': target=books.length;count=books.filter(u=>recent.includes(u)).length;break;
            case 'tasting': target=3;count=books.filter(u=>state.history[u]?.chapter>=from).length;detail=g.choice || '';break;
            case 'slow': count=daily(state.activity[books[0]]?.text || [],g.zone,from,to).size;break;
            case 'author': books=recent.filter(u=>authors(u).includes(words(g.value)));count=books.length;break;
            case 'decades': books=recent.filter(u=>g.decades.includes(Math.floor(year(u)/10)*10));
                target=3;count=new Set(books.map(u=>Math.floor(year(u)/10))).size;break;
            case 'quotes': quotes=notes.filter(n=>n.at>=from && n.at<to);
                books=[...new Set(quotes.map(n=>n.uid))];count=books.length;break;
            case 'genre': books=recent.filter(u=>genres(u).includes(words(g.value)));target=1;count=books.length;break;
            case 'buddy': case 'random': target=1;count=Number(recent.includes(books[0]));break;
            case 'reread': target=1;count=Number((state.history[books[0]]?.again || 0)>=from);break;
            case 'bingo': {
                const flags=[recent.some(u=>authors(u).some(a=>!g.known.includes(a))),
                    recent.some(u=>genres(u).some(a=>!g.before.includes(a))),recent.some(u=>year(u)>0 && year(u)<g.birthYear)];
                detail=flags.map((on,i)=>(on?'✓ ':'○ ')+['Новый автор','Новый жанр','До моего рождения'][i]).join(' · ');
                books=recent;count=flags.filter(Boolean).length;target=3;break;
            }
        }
        const achieved=count>=target && (g.kind!=='tasting' || !!g.choice);
        if(achieved && g.kind!=='weekly') g.done ||= now;
        if(achieved) {
            const badge={annual:'year',series:'volumes',random:'dice',genre:'compass',reread:'encore'}[g.kind];
            if(badge) award(badge,books,g.value || (g.kind==='annual'?String(beginning.getUTCFullYear()):''));
        }
        goals.push({...g,id,count,target,complete:!!g.done || achieved,expired:to<=now && !g.done,
            evidence:books,quotes,detail});
    }
    const monthStart=Date.UTC(datesec(utcDay(now,zone)).getUTCFullYear(),datesec(utcDay(now,zone)).getUTCMonth(),1)/1000-zone*60;
    const monthNotes=notes.filter(n=>n.at>=monthStart).sort((a,b)=>b.at-a.at);
    const needed=new Set([...goals.flatMap(g=>[...g.books,...g.evidence]),
        ...Object.values(state.earned).flatMap(x=>x.books),...monthNotes.map(n=>n.uid),...shelves.flatMap(s=>s.books)]);
    return JSON.stringify({state,view:{goals,earned:state.earned,shelves,monthNotes,
        notes:notes.filter(n=>state.earned.margins?.books?.includes(n.uid)),
        calendar:Object.fromEntries(daily(textSpans,zone)),calendarComplete:true,calendarThroughDay:utcDay(now,zone),
        books:[...needed].map(uid=>meta.get(uid)||{uid,title:uid})}});
})
