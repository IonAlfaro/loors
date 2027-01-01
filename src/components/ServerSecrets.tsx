import { SecretsManager } from "./SecretsManager";

/** The secrets a server's workflows name with `${secret:…}`. Values go in and never come back. */
export function ServerSecrets({ serverId }: { serverId: string }) {
  return <SecretsManager serverId={serverId} showTitle={false} />;
}
