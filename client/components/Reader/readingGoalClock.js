// Each interval has its own storage key. Tabs can replay and acknowledge the same
// interval without dropping a concurrent write from another book or device.
function isValidGoalEvent(ev) {
    return !!(ev && typeof ev === 'object'
        && typeof ev.uid === 'string' && ev.uid.trim()
        && (ev.mode === 'text' || ev.mode === 'audio')
        && Number.isSafeInteger(ev.start) && Number.isSafeInteger(ev.end)
        && ev.start >= 1 && ev.end > ev.start && ev.end - ev.start <= 21600);
}

function goalClock(source, api, mode) {
    let active, busy=false, disposed=false, lastInput=Date.now(), firstChapter=false;
    const keyPrefix=owner=>'inpx.goals.'+encodeURIComponent(owner)+'.'+mode+'.';
    async function flush(owner) {
        if (busy || !owner || source()?.owner!==owner) return;
        busy=true;
        try {
            const rawKeys=Object.keys(localStorage).filter(k=>k.startsWith(keyPrefix(owner))).slice(0,96);
            const keys=[], events=[];
            for (const k of rawKeys) {
                let ev=null;
                try { ev=JSON.parse(localStorage.getItem(k)); }
                catch { ev=null; }
                if (!isValidGoalEvent(ev)) {
                    try { localStorage.removeItem(k); } catch { /* ignore storage removal errors */ }
                    continue;
                }
                keys.push(k);
                events.push(ev);
            }
            if (!events.length) return;
            const reply=await api().request({action:'reading-goals',operation:'activity',events},15,
                {suppressProfileLogin:true,userId:owner});
            if (reply?.accepted) for (const key of keys) localStorage.removeItem(key);
        } catch { /* Retry when this profile resumes. */ }
        finally { busy=false; }
    }
    function close(options) {
        if (!active) return;
        const shouldFlush=options?.flush !== false;
        const end=Math.floor(Date.now()/1000), duration=Math.min(240,Math.floor((performance.now()-active.clock)/1000));
        if (duration>0) {
            const row={uid:active.uid,mode,start:end-duration,end,chapter:active.chapter};
            try {
                const key=keyPrefix(active.owner)+encodeURIComponent(row.uid)+'.'+row.start+'.'+end+'.'+Number(row.chapter);
                localStorage.setItem(key,JSON.stringify(row));
            } catch { /* The browser may disallow local storage. */ }
        }
        const owner=active.owner;
        active=null;
        if (shouldFlush) void flush(owner);
    }
    function sample() {
        if (disposed) return;
        const current=source(), now=Date.now();
        const on=current?.ready && (mode==='audio' || (!document.hidden && document.hasFocus() && now-lastInput<300000));
        const changed=active && (current?.owner!==active.owner || current?.uid!==active.uid);
        if (active && (!on || changed || now-active.start>=120000)) {
            const willRollSameOwner=on && active.owner===current.owner;
            close({flush:!willRollSameOwner});
        }
        if (!on || changed) firstChapter=false;
        if (!on) return;
        if (!active) {
            active={owner:current.owner,uid:current.uid,start:now,clock:performance.now(),chapter:false};
            void flush(current.owner);
        }
        if (firstChapter && current.index>0) active.chapter=true;
        firstChapter=current.index===0;
    }
    const interact=()=>{lastInput=Date.now();};
    const stop=()=>{close();firstChapter=false;};
    const timer=setInterval(sample,15000);
    for (const event of ['pointerdown','keydown','scroll']) window.addEventListener(event,interact,{passive:true,capture:true});
    if (mode==='text') {document.addEventListener('visibilitychange',sample);window.addEventListener('blur',stop);}
    window.addEventListener('pagehide',stop);
    return {sample,stop,dispose(){
        disposed=true;clearInterval(timer);stop();
        for (const event of ['pointerdown','keydown','scroll']) window.removeEventListener(event,interact,true);
        document.removeEventListener('visibilitychange',sample);
        window.removeEventListener('pagehide',stop);
        window.removeEventListener('blur',stop);
    }};
}

module.exports = {goalClock};
