// Compare titles without changing displayed names or saved search URLs.
export function titleSearchKey(value: string): string {
  return value.toLowerCase().replace(/['‘’ʼ＇]/gu, '').replace(/[.\s]+/gu, ' ').trim();
}

export function matchesTitle(title: string, query: string): boolean {
  const key = titleSearchKey(query);
  return key ? titleSearchKey(title).includes(key) : title.toLowerCase().includes(query.toLowerCase());
}
