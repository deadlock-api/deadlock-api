import { LogOut } from "lucide-react";

import { Button } from "~/components/ui/button";
import { Spinner } from "~/components/ui/spinner";
import { usePatronAuth } from "~/hooks/usePatronAuth";

/** Ends the patron session, so another Patreon account can sign in. */
export function LogoutButton() {
  const { logout, isLoggingOut } = usePatronAuth();
  return (
    <Button variant="outline" onClick={() => void logout()} disabled={isLoggingOut}>
      {isLoggingOut ? <Spinner /> : <LogOut />}
      Log out
    </Button>
  );
}
