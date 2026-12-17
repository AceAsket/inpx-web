// initial state
const state = {
    config: {},
    uiSync: {available: false, local: false, error: false},
    settings: {
        accessToken: '',
        currentUserId: '',
        profileAccessToken: '',
        expandedAuthor: [],
        expandedSeries: [],

        defaultsSet: false,
        
        //uiDefaults
        limit: 20,
        downloadAsZip: false,
        showCounts: true,
        showRates: true,
        showInfo: true,
        autoLoadBookReviews: false,
        autoLoadAuthorInfo: false,
        showGenres: true,
        bookCardView: 'cards',
        showDates: false,
        showDeleted: false,
        abCacheEnabled: true,
        langDefault: '',
        showJson: false,
        showNewReleaseAvailable: true,
        darkTheme: false,
        themeMode: '',
        uiTheme: 'emerald',
        uiAccent: '',
        uiDensity: 'normal',
        startPage: 'overview',
        lastSection: '/overview',
        bookClickAction: 'actions',
        readerFollowAppTheme: false,
        showAppPromo: true,
        showDiscoveryNewest: true,
        showDiscoveryPopular: true,
        showDiscoveryContinueReading: true,
        showDiscoveryFromLists: true,
        showDiscoveryUnfinishedSeries: true,
        showDiscoveryExternal: true,
        showDiscoverySimilar: true,
        showDiscoveryUnreadOnly: false,
        compactDiscoveryCards: false,
        discoveryNewestLimit: 8,
        discoveryPopularLimit: 8,
        discoveryExternalLimit: 12,
        discoveryExternalSource: '',
        discoveryExternalName: '',
        discoveryExternalUrl: '',
        discoveryExternalTtlMinutes: 1440,
        discoveryExternalFilter: 'books',
        discoveryExternalGenreUrl: '',
        discoveryExternalGenreName: '',
    },    
};

// getters
const getters = {};

// actions
const actions = {};

// mutations
const mutations = {
    setUiSync(state, status) {
        state.uiSync = status;
    },
    setConfig(state, value) {
        state.config = value;
    },
    setProfileFollowAppTheme(state, {userId, value}) {
        const profile = state.config.currentUserProfile;
        if (typeof value === 'boolean' && state.config.profileAuthorized && profile?.id === userId
            && (!state.settings.currentUserId || state.settings.currentUserId === userId) && !profile.anonymousProfile) {
            profile.readerPreferences ||= {};
            profile.readerPreferences.followAppTheme = value;
        }
    },
    setSettings(state, value) {
        const patch = Object.assign({}, value);
        if (Object.prototype.hasOwnProperty.call(patch, 'darkTheme')
            && !Object.prototype.hasOwnProperty.call(patch, 'themeMode')) {
            patch.themeMode = patch.darkTheme ? 'dark' : 'light';
        } else if (Object.prototype.hasOwnProperty.call(patch, 'themeMode')
            && !Object.prototype.hasOwnProperty.call(patch, 'darkTheme')) {
            if (patch.themeMode === 'dark')
                patch.darkTheme = true;
            else if (patch.themeMode === 'light')
                patch.darkTheme = false;
        }
        state.settings = Object.assign({}, state.settings, patch);
    },
};

export default {
    namespaced: true,
    state,
    getters,
    actions,
    mutations
};
