#include <stdio.h>
#include <stdlib.h>
int main(){int m[3][3]; int i; int j; for(i=0;i<3;i++) for(j=0;j<3;j++) m[i][j]=i*j; printf("%d\n",m[2][2]); return 0;}