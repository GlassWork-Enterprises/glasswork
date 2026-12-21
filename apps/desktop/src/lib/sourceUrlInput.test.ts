import {describe,it,expect}from'vitest';
import{normalizeSourceUrl,sourceUrlInputError}from'./sourceUrlInput';
describe('source URL syntax only',()=>{
 for(const value of ['https://example.com','http://example.com/a?x=1#part','example.com/path','  example.com  ','HTTPS://EXAMPLE.COM','https://example.com:8443','https://例え.テスト/資料','http://localhost:8000','http://[::1]:8000'])it('retains supported syntax '+value,()=>expect(sourceUrlInputError(value)).toBeNull());
 for(const value of ['','  ','https://','http://','https://exa mple.com','https://example.com:99999','ftp://example.com','file:///synthetic','https://[broken'])it('rejects invalid/nonweb syntax with fixed guidance '+value,()=>{const error=sourceUrlInputError(value);expect(error).toBe('Enter a valid http:// or https:// URL with a website address, such as https://example.com.');expect(error).not.toContain('builder error');});
 it('preserves bare-host normalization',()=>expect(normalizeSourceUrl('  example.com/path  ')).toBe('https://example.com/path'));
 it('preserves explicit scheme string without reserialization',()=>expect(normalizeSourceUrl('HTTPS://EXAMPLE.COM/a')).toBe('HTTPS://EXAMPLE.COM/a'));
});
