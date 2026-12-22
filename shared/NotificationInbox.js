// Evaluated by both the Node server and the standalone Rust reader state.
function notificationInbox({stored = {}, earned = {}, badges = [], signals = [], admin = false,
    operation = 'list', payload = {}, summary = false}) {
    const categories = {
        announcement:'Сообщения администратора', audio:'Озвучка', archive:'Архивы серий',
        delivery:'Ошибки отправки', collection:'Живые подборки', achievement:'Достижения',
        index:'Индексация каталога', backup:'Резервные копии', storage:'Хранилище профилей',
        update:'Версии сервера', integration:'Работа интеграций', security:'Изменения правил доступа'
    };
    const administrative = ['index','backup','storage','update','integration','security'];
    const allowed = Object.keys(categories).filter(kind => admin || !administrative.includes(kind));
    const state = {...(stored || {})};
    const events = Array.isArray(state.events) ? state.events : [];
    const settings = Object.fromEntries(allowed.map(kind => [kind,
        typeof state.settings?.[kind] === 'boolean' ? state.settings[kind] : kind !== 'achievement']));
    if (operation === 'settings') {
        if (!allowed.includes(payload.kind) || typeof payload.enabled !== 'boolean') throw Error('Некорректная категория уведомлений');
        state.settings = {...state.settings, [payload.kind]:payload.enabled};
        settings[payload.kind] = payload.enabled;
    } else if (operation !== 'list' && operation !== 'seen') throw Error('Неизвестное действие с уведомлениями');

    const rows = [...signals, ...events];
    if (settings.achievement) for (const [key, title] of badges) {
        const award = earned?.[key];
        if (Number.isSafeInteger(award?.at) && award.at > 0) rows.push({id:'achievement:'+key, kind:'achievement', title});
    }
    const visible = rows.filter(row => allowed.includes(row.kind) && settings[row.kind]);
    const seen = new Set(Array.isArray(state.seen) ? state.seen : []);
    if (operation === 'seen') {
        if (!Array.isArray(payload.ids) || payload.ids.length > 256) throw Error('Некорректный список уведомлений');
        const ids = new Set(payload.ids);
        for (const row of visible) if (ids.has(row.id)) {seen.delete(row.id); seen.add(row.id);}
        state.seen = [...seen].slice(-512);
    }
    const unique = new Map();
    for (const row of visible) if (!unique.has(row.id) && !seen.has(row.id)) unique.set(row.id, row);
    return {state, view:{notifications:summary ? [] : [...unique.values()],
        notificationCount:unique.size, categories:allowed.map(kind => ({kind,label:categories[kind],scope:administrative.includes(kind) ? 'server' : 'personal',enabled:settings[kind]})), admin}};
}
if (typeof module !== 'undefined') module.exports = notificationInbox;
