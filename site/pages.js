const all = (selector) => Array.from(document.querySelectorAll(selector))
const labels = all('[data-en]').map(node => [node, node.innerHTML])
const tabs = all('[data-scene]')
let language = 'zh'
try { if (localStorage.getItem('tamiox-language') === 'en') language = 'en' } catch {}

function select(buttons, current) {
  buttons.forEach(b => b.setAttribute('aria-pressed', String(b === current)))
}

function showScene(button) {
  if (!button) return
  select(tabs, button)
  const key = button.dataset.scene
  const image = document.querySelector('#scene-image')
  image.src = 'assets/' + key + '-' + language + '.png'
  image.alt = 'TamioX · ' + button.textContent
  document.querySelector('#caption').textContent = button.dataset[language + 'Caption']
  document.querySelector('.scene-info a').href = 'guide.html#' + key
}

function render() {
  document.documentElement.lang = language === 'en' ? 'en' : 'zh-CN'
  for (const [node, zh] of labels) node.innerHTML = language === 'en' ? node.dataset.en : zh
  select(all('[data-language]'), document.querySelector('[data-language="' + language + '"]'))
  showScene(document.querySelector('[data-scene][aria-pressed=true]'))
}

all('[data-language]').forEach(b => b.addEventListener('click', () => {
  language = b.dataset.language
  try { localStorage.setItem('tamiox-language', language) } catch {}
  render()
  document.querySelector('.manual section:target')?.scrollIntoView()
}))
tabs.forEach(b => b.addEventListener('click', () => showScene(b)))
render()

const platforms = all('[data-os]')
if (platforms.length) {
  const show = button => {
    select(platforms, button)
    all('.download-card').forEach(card => { card.hidden = card.id !== button.dataset.os })
  }
  platforms.forEach(b => b.addEventListener('click', () => show(b)))
  const os = navigator.platform || ''
  const recommended = /Win/.test(os) ? 'win' : /Mac/.test(os) && navigator.maxTouchPoints < 2
    ? 'mac' : /Linux/.test(os) && !/Android/.test(navigator.userAgent) ? 'linux' : ''
  const choice = platforms.find(b => b.dataset.os === location.hash.slice(1)) ||
    platforms.find(b => b.dataset.os === recommended)
  if (choice) show(choice)
}

const contents = document.querySelector('.topics button')
if (contents) {
  contents.addEventListener('click', () => {
    contents.setAttribute('aria-expanded', String(contents.getAttribute('aria-expanded') !== 'true'))
  })
  const links = all('#chapters a')
  links.forEach(a => a.addEventListener('click', () => contents.setAttribute('aria-expanded', 'false')))
  const update = () => {
    const active = links.filter(a => document.getElementById(a.hash.slice(1)).getBoundingClientRect().top <= 196).pop() || links[0]
    for (const a of links) a === active ? a.setAttribute('aria-current', 'location') : a.removeAttribute('aria-current')
  }
  window.addEventListener('scroll', update, {passive:true})
  update()
}

document.documentElement.classList.add('enhanced')
if ('IntersectionObserver' in window && !matchMedia('(prefers-reduced-motion: reduce)').matches) {
  const reveal = new IntersectionObserver(entries => {
    for (const entry of entries) if (entry.isIntersecting) {
      entry.target.classList.add('is-visible')
      reveal.unobserve(entry.target)
    }
  })
  all('.reveal').forEach(el => reveal.observe(el))
  document.documentElement.classList.add('motion-enabled')
}
