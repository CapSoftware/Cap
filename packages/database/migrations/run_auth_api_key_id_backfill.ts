import { runAuthApiKeyIdBackfill } from "./auth_api_key_id_backfill.ts";

const updated = await runAuthApiKeyIdBackfill();
console.log(`auth_api_keys rows converted to hashed ids: ${updated}`);
process.exit(0);
