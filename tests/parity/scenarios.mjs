// Parity scenarios: each runs on the native app and the web app from the same fixture
// library. `state` = comma-separated `parity::apply_states` names; `steps` = scripted input
// (`click:x,y` in window points, `keys:cmd-a enter`, `type:text`, `wait:ms`); `expect` =
// extra assertions on the (web) state dump.

export const WINDOW = { width: 1280, height: 820 };

const subject = (want) => (d) =>
  d.document.subject === want ? null : `subject is ${JSON.stringify(d.document.subject)}, want ${JSON.stringify(want)}`;

export const SCENARIOS = [
  // --- Appearance of every screen and overlay -------------------------------------------
  { name: 'landing', state: 'landing' },
  { name: 'landing-light', state: 'landing_light' },
  { name: 'setup-banner', state: 'setup_banner' },
  { name: 'setup-welcome', state: 'setup' },
  { name: 'setup-review-cadet', state: 'setup_review' },
  { name: 'document', state: 'doc' },
  { name: 'document-light-guides', state: 'light,guides' },
  { name: 'document-focus', state: 'focus' },
  { name: 'official-dual-signature', state: 'dualsig' },
  { name: 'long-signature', state: 'longsig' },
  { name: 'unit-seal', state: 'unitseal' },
  { name: 'diagnostics', state: 'diagnostics' },
  { name: 'kind-menu', state: 'kind' },
  { name: 'palette', state: 'palette' },
  { name: 'templates', state: 'templates' },
  { name: 'library', state: 'library' },
  { name: 'people', state: 'people' },
  { name: 'settings', state: 'settings' },
  { name: 'settings-people', state: 'settings-people' },
  { name: 'settings-light', state: 'settings-light' },
  {
    name: 'settings-files',
    state: 'settings-mcp',
    knownVisualDifference: 'the web build has no MCP server card',
  },
  {
    name: 'export',
    state: 'export',
    knownVisualDifference: 'the web build has no CAC-signed PDF option',
  },

  // --- Behavior: the same input must produce the same app state -------------------------
  {
    name: 'edit-subject',
    state: 'subject',
    steps: ['keys:cmd-a', 'type:Parity Check Subject Line', 'keys:escape'],
    expect: [subject('Parity Check Subject Line')],
  },
  {
    name: 'edit-paragraph',
    state: 'paragraph',
    steps: ['keys:end', 'type: Both builds must wrap this sentence identically.', 'keys:escape'],
  },
  {
    name: 'palette-theme-toggle',
    state: 'palette',
    steps: ['type:light', 'wait:200', 'keys:enter'],
    expect: [(d) => (d.dark === false ? null : 'palette "light" command did not switch to the light theme')],
  },
  {
    name: 'undo-redo',
    state: 'subject',
    steps: ['keys:cmd-a', 'type:Undo Me', 'keys:escape', 'wait:900', 'keys:cmd-z', 'wait:200', 'keys:cmd-shift-z'],
  },
];

// The full first-run cadet setup, driven entirely by clicks and typing.
SCENARIOS.push({
  name: 'wizard-cadet-flow',
  state: 'setup',
  steps: [
    'click:341,504', // "Use cadet preset"
    'click:443,267', 'keys:cmd-a', 'type:Jordan', // first name
    'click:836,267', 'keys:cmd-a', 'type:Rivera', // last name
    'click:623,398', // Class of <third class year>
    'click:572,530', 'type:Wolfpack', // squadron by nickname
    'wait:300',
    'click:971,705', // Continue -> Review
    'wait:400',
    'click:971,705', // Finish
    'wait:400',
  ],
  expect: [
    (d) => (d.settings.setup_status === 'Completed' ? null : `setup_status ${d.settings.setup_status}`),
    (d) => {
      const me = d.people.find((p) => p.is_default_author);
      if (!me) return 'no default author after setup';
      return me.last_name === 'Rivera' && me.first_name === 'Jordan' ? null : `default author ${me.first_name} ${me.last_name}`;
    },
    (d) => (d.settings.default_unit_seal_path ? null : 'no squadron patch configured'),
  ],
});
