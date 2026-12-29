export type Lang = 'ts' | 'http';

/* Calls this gateway answers, with the names to change in capitals or as `your-type`.
 * [DD-6] */
export const SNIPPETS: Record<Lang, string[]> = {
  ts: [
    'import { createHttpGateway, login, sessionPolicy, whoami } from "@midgard/sdk";',
    '',
    'const { token } = await login(baseUrl, { username, password, totp });',
    'const policy = sessionPolicy(await whoami(baseUrl, token));',
    'const midgard = createHttpGateway({ baseUrl, token, policy });',
    '',
    'const page = await midgard.query({ policy, objectType: "your-type", maxResults: 50 });',
    'const near = await midgard.searchAround("your-type/your-id", 2);',
  ],
  http: [
    'curl "$GATEWAY/api/v1/query" \\',
    '  -H "Authorization: Bearer $TOKEN" \\',
    '  -H "Content-Type: application/json" \\',
    '  -d \'{"objectType": "your-type", "maxResults": 50}\'',
  ],
};
