import { PROVIDER_INFO } from '@/lib/tauri';

export { MODELS, modelDisplayName } from '@/lib/modelCatalog';

export const PROVIDERS = Object.entries(PROVIDER_INFO).map(([id, info]) => ({
  value: id,
  label: info.name,
})).filter((provider) => provider.value !== 'glasswork_cloud');
