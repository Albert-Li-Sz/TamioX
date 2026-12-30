const languageButtons = document.querySelectorAll('[data-language]');
let language = localStorage.getItem('tamiox-language') || 'zh';
function renderPageLanguage() {
  document.documentElement.lang = language === 'zh' ? 'zh-CN' : 'en';
  document.querySelectorAll('[data-page-zh][data-page-en]').forEach((element) => {
    element.innerHTML = language === 'zh' ? element.dataset.pageZh : element.dataset.pageEn;
  });
  languageButtons.forEach((button) => button.classList.toggle('active', button.dataset.language === language));
}
languageButtons.forEach((button) => button.addEventListener('click', () => {
  language = button.dataset.language;
  localStorage.setItem('tamiox-language', language);
  renderPageLanguage();
}));
renderPageLanguage();
const observer = new IntersectionObserver((entries) => entries.forEach((entry) => {
  if (entry.isIntersecting) {
    entry.target.classList.add('is-visible');
    observer.unobserve(entry.target);
  }
}), { threshold: .1 });
document.querySelectorAll('.reveal').forEach((element) => observer.observe(element));
