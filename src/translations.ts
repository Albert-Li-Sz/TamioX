import base from "./zh.json"

// Import the whole dictionary once. Separate dynamic imports can cause
// WebKit to request the same bundled file once per source dictionary.
const parts = import.meta.glob<Record<string, string>>("./i18n/*.json", { eager: true, import: "default" })
const translations: Record<string, string> = Object.assign(Object.create(null), base, ...Object.values(parts))
export default translations
