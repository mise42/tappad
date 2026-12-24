const DEVELOPMENT_VARIANT = 'development';

module.exports = ({ config }) => {
  if (process.env.TAPPAD_APP_VARIANT !== DEVELOPMENT_VARIANT) return config;

  return {
    ...config,
    name: 'TapPad Dev',
    slug: 'tappad-mobile-dev',
    // The dev build also opens tappad:// pairing links so QR pairing can be tested; Android asks which app to use
    // when the release app is installed too.
    scheme: ['tappad-dev', 'tappad'],
    android: {
      ...config.android,
      package: 'com.miselabs.tappad.mobile.dev',
    },
  };
};
