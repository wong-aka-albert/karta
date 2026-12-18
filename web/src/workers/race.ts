/** Worker 与调用方共用的递增请求闸门。 */
export class LatestRequest {
  private latest = 0;

  begin(): number {
    this.latest += 1;
    return this.latest;
  }

  start(requestId: number): void {
    if (requestId > this.latest) this.latest = requestId;
  }

  isLatest(requestId: number): boolean {
    return requestId === this.latest;
  }

  invalidate(): void {
    this.latest += 1;
  }
}
