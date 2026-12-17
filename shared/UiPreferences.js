// Only these scalar values may cross devices. Never copy a Vuex snapshot into a profile.
const schema = require('./ui-preferences.json');

function valid(rule, value) {
    if (Array.isArray(rule)) return rule.includes(value);
    switch (rule) {
        case 'boolean': return typeof value === 'boolean';
        case 'pageSize': return Number.isInteger(value) && value >= 1 && value <= 1000;
        case 'color': return typeof value === 'string' && (value === '' || /^#[0-9a-f]{6}$/i.test(value));
        case 'languages': return typeof value === 'string' && value.length <= 256 && !/[^a-z0-9_,-]/i.test(value);
        case 'externalLimit': return Number.isInteger(value) && value >= 1 && value <= 120;
        default: return false;
    }
}

function normalize(input) {
    const result = {};
    if (input && typeof input === 'object' && !Array.isArray(input)) {
        for (const [key, rule] of Object.entries(schema)) {
            if (Object.hasOwn(input, key) && valid(rule, input[key])) result[key] = input[key];
        }
    }
    return result;
}

module.exports = {normalize};
