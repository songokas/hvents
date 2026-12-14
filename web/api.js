// The requests to hvents, authorised with the token of the printed link

const KEY = "hvents-token";

/** Takes the token out of the address so it is not left in the history */
export function takeToken() {
  const given = location.hash.slice(1);
  if (given) {
    sessionStorage.setItem(KEY, given);
    history.replaceState(null, "", location.pathname);
  }
}

export async function request(method, path, body) {
  const response = await fetch(path, {
    method,
    headers: { "X-Hvents-Token": sessionStorage.getItem(KEY) ?? "" },
    body: body && JSON.stringify(body),
  });
  const answer = await response.json().catch(() => ({}));
  return { status: response.status, answer };
}
