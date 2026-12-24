const { readFileSync, readdirSync } = require('node:fs')
const { join } = require('node:path')

const dir = join(__dirname, '..', 'locales')
const read = file => JSON.parse(readFileSync(join(dir, file), 'utf8'))
const source = read('en.json')

function check(expected, actual, path = []) {
  if (typeof expected === 'string') {
    if (typeof actual !== 'string' || !actual.trim()) {
      throw new Error('Missing or empty translation at ' + JSON.stringify(path))
    }
    const tokens = text => (text.match(/\{\{[^{}]+\}\}/g) || []).sort()
    expect(tokens(actual)).toEqual(tokens(expected))
    return
  }
  if (expected && typeof expected === 'object') {
    for (const [key, value] of Object.entries(expected)) {
      const next = actual && Object.prototype.hasOwnProperty.call(actual, key)
        ? actual[key] : undefined
      check(value, next, [...path, key])
    }
  }
}

for (const file of readdirSync(dir).filter(name => name.endsWith('.json') && name !== 'en.json')) {
  test(file + ' covers English messages and retains interpolation fields', () => {
    check(source, read(file))
  })
}

const React = require('react')
const { render, screen } = require('@testing-library/react')
const { I18nextProvider } = require('react-i18next')
const i18next = require('i18next')
const Dashboard = require('../components/UpgradeProposalDashboard').default

jest.mock('../api/client', () => ({ apiClient: {} }))

test.each(['es', 'fr'])('%s dashboard resolves the default translation bundle without fallback', async lng => {
  const messages = read(lng + '.json')
  const i18n = i18next.createInstance()
  await i18n.init({ lng, fallbackLng: false, resources: { [lng]: { translation: messages } } })
  render(React.createElement(I18nextProvider, { i18n }, React.createElement(Dashboard, {
    adminAddress: 'admin',
    walletAddress: 'admin',
    fetchProposals: async () => [{ id: '1', timelockEndsAt: Date.now() + 60000 }],
  })))
  const labels = messages.upgradeProposal
  expect(screen.getByRole('heading', { name: labels.title })).toBeInTheDocument()
  expect(await screen.findByRole('button', { name: labels.approve })).toBeInTheDocument()
  expect(screen.getByRole('button', { name: labels.reject })).toBeInTheDocument()
  expect(screen.getByText(labels.unlocksIn.split('{{time}}')[0].trim(), { exact: false })).toBeInTheDocument()
})
