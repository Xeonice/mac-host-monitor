import { NextResponse, type NextRequest } from 'next/server';

export function proxy(request: NextRequest) {
  const accept = (request.headers.get('accept') || '').toLowerCase();
  const wantsMarkdown =
    accept.includes('text/markdown') ||
    (accept.includes('text/plain') && !accept.includes('text/html'));

  if (wantsMarkdown && request.nextUrl.pathname === '/') {
    const res = NextResponse.rewrite(new URL('/install.md', request.url));
    res.headers.set('Vary', 'Accept');
    return res;
  }

  const res = NextResponse.next();
  if (request.nextUrl.pathname === '/') {
    res.headers.set('Vary', 'Accept');
  }
  return res;
}

export const config = {
  matcher: ['/'],
};
