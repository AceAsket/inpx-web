const actions = {
    back:'Предыдущая страница', next:'Следующая страница', contents:'Оглавление',
    search:'Поиск по страницам', bookmarks:'Закладки', audio:'Озвучивание', fullscreen:'Полный экран',
};
const defaults = {back:'KeyP',next:'KeyN',contents:'KeyC',search:'KeyS',bookmarks:'KeyB',audio:'KeyA',fullscreen:'KeyF'};
function storageKey(user) {
    return 'inpx.reader.keys.' + encodeURIComponent(user || 'guest');
}
function supported(event) {
    return !event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey &&
        !event.isComposing && /^(Key[A-Z]|Digit[0-9])$/.test(event.code);
}
function label(code) {
    return code ? code.replace(/^(Key|Digit)/, '') : 'Нет';
}
function read(user) {
    try {
        const saved = JSON.parse(localStorage.getItem(storageKey(user)));
        if (saved && Object.keys(actions).every(key => saved[key] === '' || supported({code:saved[key]})))
            return saved;
    } catch { /* Local storage may be blocked. */ }
    return {...defaults};
}
function bind(keys, action, code) {
    if (!Object.hasOwn(actions, action) || (code && !supported({code}))) throw new Error('Используйте букву или цифру без модификаторов');
    const duplicate = code && Object.keys(actions).find(name => name !== action && keys[name] === code);
    if (duplicate) throw new Error('Эта клавиша уже назначена для действия «' + actions[duplicate] + '»');
    return {...keys, [action]:code};
}
function shortcut(user, event) {
    if (!supported(event) || event.defaultPrevented) return '';
    const keys = read(user);
    return Object.keys(actions).find(name => keys[name] === event.code) || '';
}
module.exports = {actions,defaults,storageKey,label,read,bind,shortcut,supported};
