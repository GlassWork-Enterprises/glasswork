export function LoadingScreen() {
  return (
    <div className="flex h-screen items-center justify-center bg-background">
      <div className="text-center">
        <div className="mx-auto mb-4 h-12 w-12 animate-spin rounded-full border-2 border-accent border-t-transparent" />
        <h2 className="text-lg font-semibold">GlassWork</h2>
        <p className="text-sm text-muted-foreground">Initializing...</p>
      </div>
    </div>
  );
}
