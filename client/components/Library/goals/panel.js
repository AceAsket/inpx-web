/* Local UI shared by the web profile and the Android reader. All profile text is rendered as text. */
function mountReadingGoals(root, catalog, host) {
    'use strict';
    let view, busy=false, version=0, closed=false;
    const byKind=new Map(catalog.goals.map(g=>[g[0],g]));
    function currentClock() {
        const date=new Date();
        const zone=-date.getTimezoneOffset();
        const today=new Date(date.getTime()+zone*60000).toISOString().slice(0,10);
        return {date,zone,today};
    }
    function element(tag,text,parent) {
        const node=root.ownerDocument.createElement(tag);
        if(text!=null) node.textContent=text;
        if(parent) parent.append(node);
        return node;
    }
    function btn(parent,text,run) {
        const b=element('button',text,parent); b.type='button';
        b.onclick=()=>{if(!busy) Promise.resolve().then(run).catch(showError);};return b;
    }
    function showError(e) {if(!closed){msg.textContent=e?.message || String(e);msg.scrollIntoView({block:'nearest'});}}
    const msg=element('p','',root);msg.setAttribute('role','status');
    const main=element('div',null,root);
    const title=uid=>view.books.find(b=>b.uid===uid)?.title || uid;
    const bookNames=ids=>ids.map(title).join(' · ');
    function field(parent,text,type,value) {
        const l=element('label',text,parent),i=element('input',null,l);i.type=type;i.value=value;return i;
    }
    function select(parent,label,options) {
        const l=element('label',label,parent),s=element('select',null,l);
        for(const [id,name] of options){const o=element('option',name,s);o.value=id;}return s;
    }
    function page() {main.replaceChildren();msg.textContent='';return ++version;}
    async function send(operation,params={}) {
        if(busy || closed) return;
        busy=true;msg.textContent='Синхронизация…';
        try {
            const {zone}=currentClock();
            const result=await host.request({operation,zone,...params}); if(closed)return;
            if(result.goals) view=result;else view=await host.request({operation:'get',zone});
            if(!closed) display();
        } finally {busy=false;}
    }
    function detail(g) {
        page();btn(main,'‹ Мои цели',display);
        element('h3',byKind.get(g.kind)?.[1] || g.kind,main);
        element('p',g.count+' из '+g.target+(g.deadline?' · до '+g.deadline:''),main);
        if(g.detail && g.kind!=='tasting') element('p',g.detail,main);
        for(const uid of g.evidence) {
            const row=element('div',null,main);
            element('span',title(uid),row);
            if(g.kind==='tasting') {
                if(g.count<3) btn(row,'Прочитал первую главу',()=>send('taste',{id:g.id,bookUid:uid}));
                else if(!g.choice) btn(row,'Продолжить эту книгу',()=>send('pick',{id:g.id,bookUid:uid}));
            }
        }
        if(g.choice) element('p','Продолжу читать: '+title(g.choice),main);
        for(const n of g.quotes) element('blockquote',n.excerpt+' — '+title(n.uid),main);
        if(g.kind==='buddy') btn(main,'Поделиться приглашением',()=>host.share('Читаем вместе «'+title(g.books[0])+'»? Обсудим '+g.deadline+'.'));
        if(g.kind==='quotes' && g.quotes.length) btn(main,'Поделиться подборкой',()=>host.share(g.quotes.map(n=>n.excerpt+' — '+title(n.uid)).join('\n\n')));
        btn(main,'Удалить цель',()=>{page();element('p','Удалить эту цель? Полученные значки сохранятся.',main);
            btn(main,'Отмена',()=>detail(g));btn(main,'Удалить',()=>send('remove',{id:g.id}));});
    }
    function readingCalendar() {
        element('h3','Календарь чтения',main);
        const {date,today}=currentClock();
        const currentMonth=date.getFullYear()*12+date.getMonth();
        const todayKey=Date.parse(today)/86400000;
        const through=view.calendarThroughDay ?? todayKey;
        const previousStart=Date.UTC(date.getFullYear(),date.getMonth()-1,1)/86400000;
        const firstKnown=view.calendarComplete
            ? Object.keys(view.calendar).reduce((first,day)=>Math.min(first,Number(day)),previousStart)
            : through-84;
        const oldest=new Date(firstKnown*86400000);
        const oldestMonth=oldest.getUTCFullYear()*12+oldest.getUTCMonth();
        let selected=currentMonth;
        const section=element('div',null,main);
        const header=element('div',null,section);header.className='rg-month-header';
        const back=btn(header,'‹',()=>showMonth(selected-1));
        back.setAttribute('aria-label','Предыдущий месяц');
        const caption=element('strong',null,header);
        caption.setAttribute('aria-live','polite');
        const next=btn(header,'›',()=>showMonth(selected+1));
        next.setAttribute('aria-label','Следующий месяц');
        const grid=element('div',null,section);grid.className='rg-calendar';
        const legend=element('small','День чтения',section);legend.className='rg-calendar-key';
        let start;
        grid.addEventListener('touchstart',event=>{
            start=event.touches.length===1 ? event.touches[0] : null;
        },{passive:true});
        grid.addEventListener('touchcancel',()=>{start=null;});
        grid.addEventListener('touchend',event=>{
            if(!start || event.touches.length || !event.changedTouches.length)return;
            const touch=event.changedTouches[0],dx=touch.clientX-start.clientX,dy=touch.clientY-start.clientY;
            start=null;
            if(Math.abs(dx)>=48 && Math.abs(dx)>1.5*Math.abs(dy))showMonth(selected+(dx<0?1:-1));
        },{passive:true});
        function showMonth(target) {
            selected=Math.max(oldestMonth,Math.min(currentMonth,target));
            const year=Math.floor(selected/12),month=selected%12;
            const first=new Date(Date.UTC(year,month,1));
            const count=new Date(Date.UTC(year,month+1,0)).getUTCDate();
            caption.textContent=first.toLocaleDateString('ru-RU',{month:'long',year:'numeric',timeZone:'UTC'});
            back.disabled=selected<=oldestMonth;next.disabled=selected===currentMonth;
            grid.replaceChildren();
            for(const day of ['Пн','Вт','Ср','Чт','Пт','Сб','Вс']) element('span',day,grid);
            const leading=(first.getUTCDay()+6)%7;
            for(let i=0;i<leading;i++) element('i',null,grid).setAttribute('aria-hidden','true');
            for(let n=1;n<=count;n++) {
                const day=first.getTime()/86400000+n-1;
                const iso=new Date(day*86400000).toISOString().slice(0,10);
                const seconds=view.calendar[day] || 0;
                const cell=element('time',String(n),grid);cell.dateTime=iso;
                if(iso===today) cell.setAttribute('aria-current','date');
                if(iso>today) cell.className='rg-future';
                else if(seconds>0) cell.className='rg-read';
                const duration=seconds>0 && seconds<60?'меньше минуты':Math.floor(seconds/60)+' мин';
                const missing=day>through || (!view.calendarComplete && day<=firstKnown && !seconds);
                if(missing && iso<=today) cell.classList.add('rg-unknown');
                cell.title=iso+(iso>today?'':missing?' · нет данных':' · '+duration);
                cell.setAttribute('aria-label',cell.title);
            }
        }
        showMonth(currentMonth);
    }
    function display() {
        page();if(view.cached)msg.textContent='Сохранённые данные · сервер сейчас недоступен';
        btn(main,'Добавить цель',choose);
        if(!view.goals.length) element('p','Какую книгу или привычку хочется выбрать?',main);
        for(const g of view.goals) {
            const b=btn(main,'',()=>detail(g));b.className='rg-card';
            element('strong',(byKind.get(g.kind)?.[1] || g.kind)+(g.value?' · '+g.value:''),b);
            element('small',(g.complete?'Выполнено · ':g.expired?'Срок прошёл · ':'')+g.count+' из '+g.target,b);
            const bar=element('progress',null,b);bar.max=g.target;bar.value=g.count;
        }
        readingCalendar();
        if(view.monthNotes?.length) btn(main,'Заметки этого месяца · '+view.monthNotes.length,()=>{
            page();btn(main,'‹ Мои цели',display);
            for(const n of view.monthNotes){element('h4',title(n.uid),main);element('blockquote',n.excerpt,main);element('p',n.note,main);}
        });
        element('h3','Достижения · '+Object.keys(view.earned).length+' из '+catalog.badges.length,main);
        const grid=element('div',null,main);grid.className='rg-grid';
        for(const [id,name,condition] of catalog.badges) {
            const award=view.earned[id];
            const b=btn(grid,'',()=>{
                page();btn(main,'‹ Мои цели',display);
                const im=element('img',null,main);im.alt='';im.src=host.image(id);im.className='rg-large';
                element('h3',name,main);element('p',condition,main);
                if(award){element('p','Получено '+new Date(award.at*1000).toLocaleDateString('ru'),main);
                    element('p',bookNames(award.books),main);if(award.detail)element('p',award.detail,main);
                    if(id==='margins')for(const n of view.notes || [])element('blockquote',n.excerpt,main);}
                else element('p','Пока не получено',main);
            });
            b.className='rg-badge'+(award?'':' rg-locked');
            const im=element('img',null,b);im.alt='';im.src=host.image(id);element('span',name,b);
        }
    }
    function choose() {
        page();btn(main,'‹ Мои цели',display);element('h3','Выберите цель',main);
        for(const def of catalog.goals) {
            const b=btn(main,'',()=>form(def));b.className='rg-card';element('strong',def[1],b);element('small',def[2],b);
        }
    }
    function form([kind,name,description,fields,initial]) {
        const epoch=page();btn(main,'‹ Все цели',choose);element('h3',name,main);element('p',description,main);
        const g={kind,target:initial,books:[]};const values={};
        const has=f=>fields.includes(f);
        if(has('target')) values.target=field(main,kind==='annual'||kind==='author'?'Книг':kind==='quotes'?'Книг с цитатами':'Дней','number',initial);
        if(has('minutes')) values.minutes=field(main,'Минут в день','number',15);
        if(has('weekday')){values.weekday=select(main,'День недели',['Пн','Вт','Ср','Чт','Пт','Сб','Вс'].map((v,i)=>[i,v]));values.weekday.value='6';}
        if(has('deadline')) {values.deadline=field(main,'Дата окончания','date','');values.deadline.min=currentClock().today;}
        if(has('birthYear')) values.birthYear=field(main,'Год рождения','number','');
        if(has('decades')) values.decades=field(main,'Три десятилетия через запятую','text','1960, 1990, 2020');
        const selected=new Map();
        const catalogForm=has('book')||has('threeBooks')||has('author')||has('series')||has('genre');
        if(catalogForm) {
            const query=field(main,'Найти книгу по названию','search','');
            const found=element('div',null,main),picked=element('p','',main);
            let searchId=0;
            const take=(b,value)=>{
                if(has('threeBooks')) {
                    if(selected.has(b.uid))selected.delete(b.uid);
                    else if(selected.size<3)selected.set(b.uid,b.title);
                } else {selected.clear();selected.set(b.uid,b.title);}
                g.value=value || '';g.books=[...selected.keys()];picked.textContent=value || [...selected.values()].join(' · ');
            };
            const search=async()=>{
                const id=++searchId;
                if(!query.value.trim())return;
                found.textContent='Поиск…';
                const rows=await host.search(query.value.trim());
                if(epoch!==version || id!==searchId || closed)return;
                found.replaceChildren();
                if(!rows.length)element('p','Книг не найдено',found);
                for(const b of rows) {
                    let options=[''];
                    if(has('author')) options=String(b.author||'').split(/[:;]/).filter(Boolean);
                    if(has('series')) options=[b.series].filter(Boolean);
                    if(has('genre')) options=String(b.genre||'').split(/[:,;]/).filter(Boolean);
                    for(const value of options) btn(found,(value?value+' · ':'')+b.title,()=>take(b,value));
                }
            };
            btn(main,'Искать',search);query.onkeydown=e=>{if(e.key==='Enter')search().catch(showError);};
        }
        if(has('shelf') || has('shelfBooks')) {
            const shelf=select(main,'Полка',view.shelves.map(s=>[s.id,s.name]));
            const choices=element('div',null,main);
            const changed=()=>{g.shelf=shelf.value;g.books=[];choices.replaceChildren();
                if(has('shelfBooks'))for(const uid of view.shelves.find(s=>s.id===g.shelf)?.books || []) {
                    const label=element('label',null,choices),box=element('input',null,label);box.type='checkbox';
                    label.append(title(uid));box.onchange=()=>{g.books=box.checked?[...g.books,uid]:g.books.filter(u=>u!==uid);};
                }};
            shelf.onchange=changed;changed();
        }
        const customId='g-'+Date.now().toString(36)+'-'+Math.random().toString(36).slice(2,10);
        btn(main,'Сохранить цель',()=>{
            const id=kind==='annual'?'year-'+currentClock().today.slice(0,4):customId;
            for(const [f,i] of Object.entries(values)) g[f]=['target','minutes','weekday','birthYear'].includes(f)?Number(i.value):
                f==='decades'?i.value.split(',').map(s=>s.trim()).filter(Boolean).map(Number):i.value;
            return send('save',{id,replace:kind==='annual',goal:g});
        });
    }
    (async()=>{try{await send('get');}catch(e){showError(e);btn(main,'Повторить',()=>send('get'));}})();
    return ()=>{closed=true;version++;root.replaceChildren();};
}
if(typeof module!=='undefined') module.exports=mountReadingGoals;
