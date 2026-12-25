const formats = ['fb2', 'epub', 'epub3', 'kepub', 'kfx', 'azw3', 'azw8', 'pdf', 'mobi'];
const preferenceFields = {download:'defaultDownloadFormat', email:'defaultEmailFormat', telegram:'defaultTelegramFormat', opds:'defaultOpdsFormat'};

function normalize(value) {
    const format = String(value || '').trim().toLowerCase();
    return formats.includes(format) ? format : 'original';
}

function configured(config = {}) {
    if (config.conversionEnabled === false) return [];
    const source = Array.isArray(config.conversionFormats) ? config.conversionFormats : formats;
    return [...new Set(source.map(value => String(value).toLowerCase()))]
        .filter(format => formats.includes(format) && (format !== 'mobi' || config.mobiEnabled !== false));
}

function available(ext, config = {}) {
    const source = String(ext || '').toLowerCase();
    return ['fb2', 'epub'].includes(source) ? configured(config).filter(format => format !== source) : [];
}

function canRead(ext, config = {}) {
    if (!config.onlineReaderEnabled) return false;
    const source = String(ext || '').trim().toLowerCase();
    if (config.scanReaderEnabled && ['pdf','djvu','djv','zip'].includes(source)) return true;
    if (source !== 'epub') return source === 'fb2';
    // Older servers prepare EPUB through the configured FB2 download converter.
    return config.epubReaderEnabled ?? available(source, config).includes('fb2');
}

function resolve(ext, config = {}, preference = 'original', explicit = '') {
    const selected = String(explicit || '').trim().toLowerCase();
    if (selected === 'original' || selected === 'raw' || selected && selected === String(ext || '').toLowerCase()) return 'raw';
    // Explicit actions keep their existing server-side validation and errors.
    if (selected) return selected;
    const preferred = normalize(preference);
    return available(ext, config).includes(preferred) ? preferred : '';
}

function preference(profile = {}, channel = 'download') {
    const value = profile[preferenceFields[channel] || preferenceFields.download];
    // RC8 used one preference for web downloads and both delivery channels.
    return normalize(value === undefined && ['email', 'telegram'].includes(channel) ? profile.defaultDownloadFormat : value);
}

function profilePreference(config = {}, channel = 'download') {
    return config.profileAuthorized ? preference(config.currentUserProfile || {}, channel) : 'original';
}

module.exports = {formats, normalize, configured, available, resolve, preference, preferenceFields, profilePreference, canRead};
