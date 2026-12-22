const info = Object.freeze({version:1, features:['resumeSession','readerEvents','mobileHome','requestBudget','cancelAudio','bookSearchFormats',
    'catalogSuggest','catalogBrowse','catalogEntity','catalogRandomBook','shareLinks','telegramAccount','backupVault','overviewRecommendations','separateExternalDiscovery','overviewPinnedShelves','overviewShelfLayout','uiPreferences','libraryFollowNews','notificationInbox','profileTotp','adminProfileTotpReset','adminProfileTotpPolicy','profileAuthPolicy','adminProfileBlock','profileGenreFilter']});
const expensive = new Set(['catalog-entity','catalog-suggest','catalog-browse','search','bookSearch','get-author-book-list','get-author-series-list','get-series-book-list','get-discovery-shelves','get-overview-pinned-shelves']);
const readerChanges = new Set(['update-reader-progress','delete-reader-progress','forget-hidden-book','clear-reader-progress','update-reader-preferences',
    'update-ui-preferences',
    'add-reader-bookmark','update-reader-bookmark','delete-reader-bookmark','import-reading-lists','import-user-backup','mark-reader-books-read','mark-series-read','mark-series-until']);
function client(value) {
    if (!value || value.type !== 'android') return {type:'web',version:''};
    return {type:'android',version:/^\d{1,3}\.\d{1,3}\.\d{1,3}$/.test(value.version || '') ? value.version : ''};
}
module.exports = {info,expensive,readerChanges,client};
